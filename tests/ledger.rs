//! Synthetic loopback HTTP and transactional invoice fixtures, no provider.
#[allow(dead_code)]
mod common;
#[allow(dead_code)]
#[path = "common/control.rs"]
mod control;
#[path = "ledger/parity_47.rs"]
mod parity_47;
#[path = "ledger/reversals.rs"]
mod reversals;
#[path = "ledger/server.rs"]
mod server;
use orb_twin::{http, ledger, runtime};
include!(concat!(env!("OUT_DIR"), "/routes.rs"));
#[path = "ledger/drawdown.rs"]
mod drawdown;
use serde_json::{Value, json};
use server::Server;

const ALIAS: &str = "/customers/external_customer_id/a%2Fb%252F%2B%3F";
const NAME: &str = "a/b%2F+?";
fn grant(n: i32) -> Value {
    json!({"entry_type":"increment","amount":n})
}
fn spend(n: i32) -> Value {
    json!({"entry_type":"decrement","amount":n})
}
fn rule() -> Value {
    json!({"currency":"credits","amount":"10","threshold":"5","per_unit_cost_basis":"0.20",
        "invoice_settings":{"require_successful_payment":true,"net_terms":0,"auto_collection":true}})
}
fn id(v: &Value) -> &str {
    v["id"].as_str().unwrap()
}
fn block(v: &Value) -> String {
    format!("/credit_blocks/{}", id(&v["credit_block"]))
}

#[test]
fn split_debit_alias_replay_and_amendment() {
    let s = Server::open(None);
    let c = s.customer(NAME);
    assert_eq!(
        s.balance(ALIAS),
        json!({"balance":0,"currency":null,"pending_payment_balance":0,"next_expiry_balance":null,"next_expiry_date":null})
    );
    let first = s.entry(ALIAS, grant(2));
    let second = s.entry(ALIAS, grant(6));
    let path = format!("{ALIAS}/credits/ledger_entry");
    let headers = [("Idempotency-Key", "debit")];
    let last = s.call("POST", &path, spend(5), &headers, 201).body;
    assert_eq!(last["amount"], 3);
    assert_eq!(last["starting_balance"], 6);
    assert_eq!(last["ending_balance"], 3);
    assert_eq!(last["credit_block"], second["credit_block"]);
    let replay = s.call("POST", &path, spend(5), &headers, 201);
    assert_eq!(replay.headers["idempotent-replayed"], "true");
    assert_eq!(replay.body, last);
    let rows = s.get(&format!(
        "{c}/credits/ledger?entry_type=decrement&limit=1000"
    ));
    assert_eq!(rows["data"].as_array().unwrap().len(), 2);
    assert_eq!(rows["data"][0], last);
    assert_eq!(rows["data"][1]["amount"], 2);
    assert_eq!(rows["data"][1]["credit_block"], first["credit_block"]);
    let amend = json!({"entry_type":"amendment","amount":1,"block_id":id(&last["credit_block"])});
    assert_eq!(s.entry(&c, amend)["ending_balance"], 4);
    s.call(
        "POST",
        &path,
        json!({"entry_type":"amendment","amount":3,"block_id":id(&last["credit_block"])}),
        &[],
        400,
    );
    assert_eq!(s.balance(&c)["balance"], 4);
}

#[test]
fn threshold_payment_and_reopen() {
    let root = tempfile::tempdir().unwrap();
    let db = root.path().join("ledger.sqlite");
    let s = Server::open(Some(&db));
    let c = s.customer(NAME);
    s.entry(ALIAS, grant(6));
    let r = s.post(&format!("{ALIAS}/credits/top_ups"), rule());
    assert_eq!(s.get(&format!("{c}/credits/top_ups"))["data"], json!([r]));
    assert!(s.invoices().is_empty());
    s.entry(&c, spend(1));
    let summary = s.balance(ALIAS);
    assert_eq!(summary["balance"], 5);
    assert_eq!(summary["pending_payment_balance"], 10);
    let rows = s.get(&format!("{ALIAS}/credits/ledger?entry_type=increment"));
    let entry = &rows["data"][0];
    assert_eq!(entry["actor"], Value::Null);
    assert_eq!(entry["created_invoices"][0]["total"], "2.00");
    let p = format!("{}/invoices", block(entry));
    assert_eq!(s.get(&p)["block"]["status"], "pending_payment");
    drop(s);
    let s = Server::open(Some(&db));
    s.entry(ALIAS, spend(1));
    assert_eq!(s.balance(&c)["balance"], 4);
    assert_eq!(s.invoices().len(), 1);
    let inv = &s.invoices()[0];
    assert_eq!(inv["amount_due"], "2.00");
    assert_eq!(s.get(&p)["invoices"][0]["id"], id(inv));
    s.runtime()
        .transaction(|state| ledger::pay_invoice(state, id(inv)))
        .unwrap();
    assert!(
        s.runtime()
            .transaction(|state| ledger::pay_invoice(state, id(inv)))
            .is_err()
    );
    assert_eq!(s.get(&p)["invoices"][0]["status"], "paid");
    assert_eq!(s.balance(&c)["balance"], 14);
    assert_eq!(s.balance(&c)["pending_payment_balance"], 0);
    assert_eq!(s.invoices().len(), 1);
}

#[test]
fn signed_cash_applies_after_tax_and_reverses_exactly_once() {
    let s = Server::open(None);
    let c = s.customer(NAME);
    let cust = c.trim_start_matches("/customers/");
    s.entry(
        ALIAS,
        json!({"entry_type":"increment","amount":30,"currency":"USD"}),
    );
    let added = s.cash(&c, "increment", "15.00");
    let taken = s.cash(&c, "decrement", "3.00");
    let p = format!("{c}/balance_transactions");
    assert_eq!(s.get(&p)["data"], json!([taken, added]));
    assert_eq!(s.get(&c)["balance"], "12.00");
    let inv = s
        .runtime()
        .transaction(|state| ledger::issue_arrears(state, cust, "80", "0.10"))
        .unwrap();
    assert_eq!(inv["credits_applied"], "30");
    assert_eq!(inv["tax"], "5.00");
    let line = &inv["line_items"][0];
    assert_eq!(line["subtotal"], "80.00");
    assert_eq!(line["credits_applied"], "30");
    assert_eq!(line["amount"], "50.00");
    assert_eq!(line["tax_amounts"][0]["amount"], "5.00");
    assert_eq!(line["tax_amounts"][0]["tax_rate_percentage"], "10");
    assert_eq!(inv["total"], "55.00");
    assert_eq!(inv["amount_due"], "43.00");
    assert_eq!(s.get(ALIAS)["balance"], "0.00");
    assert_eq!(
        s.get(&format!("{c}/credits/balance?currency=USD"))["balance"],
        0
    );
    let invoice = format!("/invoices/{}", id(&inv));
    assert_eq!(s.get(&invoice), inv);
    let cancel = format!("{invoice}/void");
    let headers = [("Idempotency-Key", "restore-cash")];
    let void = s.call("POST", &cancel, Value::Null, &headers, 200).body;
    assert_eq!(void["status"], "void");
    assert_eq!(s.get(&invoice), void);
    let retry = s.call("POST", &cancel, Value::Null, &headers, 200);
    assert_eq!(retry.headers["idempotent-replayed"], "true");
    assert_eq!(retry.body, void);
    let rejected = s.call("POST", &cancel, Value::Null, &[], 400);
    parity_47::constraint(&rejected.body, "Invalid payment or credit operation");
    assert_eq!(s.get(&invoice), void);
    assert!(
        s.runtime()
            .transaction(|state| ledger::void_invoice(state, id(&inv)))
            .is_err()
    );
    assert_eq!(s.get(&c)["balance"], "12.00");
    let rows = s.get(&p);
    assert_eq!(rows["data"].as_array().unwrap().len(), 4);
    for (i, action) in ["return_from_voiding", "applied_to_invoice"]
        .iter()
        .enumerate()
    {
        let tx = &rows["data"][i];
        assert_eq!(tx["action"], *action);
        assert_eq!(tx["invoice"]["id"], inv["id"]);
        assert_eq!(tx["amount"], "12.00");
        assert_eq!(*tx, void["customer_balance_transactions"][1 - i]);
    }
}

#[test]
fn filters_metadata_paging_and_shared_expiry() {
    let s = Server::open(None);
    let c = s.customer(NAME);
    let path = format!("{c}/credits");
    let history = format!("{ALIAS}/credits/ledger");
    let first = s.entry(
        ALIAS,
        json!({"entry_type":"increment","amount":3,"expiry_date":"2026-03-03",
        "metadata":{"a":"old","b":"keep","missing":null}}),
    );
    let last = s.entry(
        ALIAS,
        json!({"entry_type":"increment","amount":7,"expiry_date":"2026-03-03"}),
    );
    assert_eq!(
        s.balance(&c),
        json!({"currency":"credits","balance":10,"pending_payment_balance":0,
        "next_expiry_balance":10,"next_expiry_date":"2026-03-03T00:00:00Z"})
    );
    assert_eq!(
        s.get(&format!("{path}/balance?currency=tokens"))["balance"],
        0
    );
    assert_eq!(
        s.get(&format!("{path}?effective_date[gt]=2026-03-01T00:00:00Z"))["data"],
        json!([])
    );
    let pg = s.get(&format!("{history}?limit=1"));
    assert_eq!(pg["data"], json!([last]));
    let cursor = pg["pagination_metadata"]["next_cursor"].as_str().unwrap();
    let pg = s.get(&format!("{history}?limit=1&cursor={cursor}"));
    assert_eq!(pg["data"], json!([first]));
    assert_eq!(
        pg["pagination_metadata"],
        json!({"next_cursor":null,"has_more":false})
    );
    s.call(
        "GET",
        &format!("{history}?currency=tokens&cursor={cursor}"),
        Value::Null,
        &[],
        400,
    );
    s.call("GET", &format!("{path}?limit=101"), Value::Null, &[], 400);
    assert_eq!(s.get(&format!("{history}?minimum_amount=3.1&entry_status=committed&created_at[lte]=2026-03-01T00:00:00Z"))["data"],json!([last]));
    let b = block(&first);
    assert_eq!(s.get(&format!("{b}/invoices"))["invoices"], json!([]));
    for (patch, expected) in [
        (
            json!({"a":"new","c":"added"}),
            json!({"a":"new","b":"keep","c":"added"}),
        ),
        (json!({"b":null}), json!({"a":"new","c":"added"})),
        (Value::Null, json!({})),
    ] {
        let reply = s.call("PUT", &b, json!({"metadata":patch}), &[], 200);
        assert_eq!(reply.body["metadata"], expected);
        assert_eq!(s.get(&history)["data"][1]["metadata"], expected);
    }
    s.control(json!({"op":"advance","to":"2026-03-03T00:00:00Z"}));
    assert_eq!(s.balance(&c)["balance"], 0);
    assert_eq!(s.get(&path)["data"], json!([]));
    assert_eq!(
        s.get(&format!("{path}?include_all_blocks=true"))["data"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    let rows = s.get(&format!("{history}?entry_type=credit_block_expiry"));
    assert_eq!(rows["data"][1]["starting_balance"], 10);
    assert_eq!(rows["data"][1]["ending_balance"], 7);
    assert_eq!(rows["data"][0]["starting_balance"], 7);
    assert_eq!(rows["data"][0]["ending_balance"], 0);
}

#[test]
fn transfer_inherits_scope_and_refund_void_reduces_once() {
    let s = Server::open(None);
    let c = s.customer(NAME);
    let other = s.customer("other");
    let filters = json!([{"field":"item_id","operator":"includes","values":["item_a"]}]);
    let e=s.entry(ALIAS,json!({"entry_type":"increment","amount":10,"currency":"tokens","expiry_date":"2026-03-10",
        "per_unit_cost_basis":"0.25","filters":filters,"invoice_settings":{"auto_collection":false,"net_terms":30}}));
    assert_eq!(e["created_invoices"][0]["due_date"], "2026-03-30T00:00:00Z");
    let source = id(&e["credit_block"]);
    let transfer = json!({"entry_type":"expiration_change","currency":"tokens","amount":4,"expiry_date":"2026-03-10",
        "target_expiry_date":"2026-03-20","block_id":source});
    let before = s.control(json!({"op":"inspect"}));
    for change in [
        json!({"currency":"USD"}),
        json!({"amount":11}),
        json!({"amount":null}),
        json!({"expiry_date":"2026-03-11"}),
        json!({"target_expiry_date":"2026-02-28"}),
    ] {
        let mut bad = transfer.clone();
        bad.as_object_mut()
            .unwrap()
            .extend(change.as_object().unwrap().clone());
        let error = s.call("POST", &format!("{c}/credits/ledger_entry"), bad, &[], 400);
        parity_47::constraint(&error.body, "Invalid ledger operation");
        assert_eq!(
            s.get(&format!("{c}/credits/ledger?currency=tokens"))["data"],
            json!([e])
        );
        assert_eq!(s.get(&block(&e))["balance"], 10);
    }
    s.call(
        "POST",
        &format!("{other}/credits/ledger_entry"),
        transfer.clone(),
        &[],
        400,
    );
    assert_eq!(s.control(json!({"op":"inspect"})), before);
    let moved = s.entry(&c, transfer);
    assert_eq!(moved["credit_block"]["id"], source);
    assert_eq!(moved["new_block_expiry_date"], "2026-03-20T00:00:00Z");
    assert_eq!(moved["starting_balance"], 10);
    assert_eq!(moved["ending_balance"], 10);
    assert_eq!(s.get(&block(&e))["balance"], 6);
    let pool = s.get(&format!("{ALIAS}/credits?currency=tokens"));
    let target = pool["data"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| id(r) != source)
        .unwrap();
    assert_eq!(target["balance"], 4);
    assert_eq!(target["filters"], filters);
    assert_eq!(target["per_unit_cost_basis"], "0.25");
    let v = s.entry(
        ALIAS,
        json!({"entry_type":"void","currency":"tokens","amount":4,"void_reason":"refund","block_id":id(target)}),
    );
    assert_eq!(v["ending_balance"], 6);
    let log = s.get(&format!("{c}/credits/ledger?currency=tokens"));
    assert_eq!(log["data"].as_array().unwrap().len(), 4);
    assert_eq!(log["data"][3], e);
    assert_eq!(log["data"][2], moved);
    assert_eq!(log["data"][0], v);
    assert_eq!(v["entry_type"], "void");
    assert_eq!(v["void_reason"], "refund");
    assert_eq!(s.get(&block(&v))["balance"], 0);
    assert_eq!(s.get(&block(&e))["balance"], 6);
    assert_eq!(
        s.get(&format!(
            "{c}/credits/ledger?currency=tokens&entry_type=decrement"
        ))["data"],
        json!([])
    );
    assert_eq!(log["data"][1]["entry_type"], "void_initiated");
    assert_eq!(log["data"][1]["ending_balance"], 10);
    assert_eq!(log["data"][1]["void_amount"], 4);
    assert_eq!(
        s.get(&format!("{c}/credits/balance?currency=tokens"))["balance"],
        6
    );
}

#[test]
fn serialized_top_up_race_then_deactivate_and_replace_per_unit() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("race.sqlite");
    let s = Server::open(Some(&db));
    let c = s.customer(NAME);
    let other = Server::open(Some(&db));
    let path = format!("{c}/credits/top_ups");
    s.entry(ALIAS, grant(6));
    let current = s.post(&path, rule());
    std::thread::scope(|scope| {
        scope.spawn(|| s.entry(&c, spend(1)));
        scope.spawn(|| other.entry(ALIAS, spend(1)));
    });
    assert_eq!(s.invoices().len(), 1);
    assert_eq!(s.balance(&c)["balance"], 4);
    assert_eq!(s.balance(ALIAS)["pending_payment_balance"], 10);
    let mut parallel = rule();
    parallel["currency"] = json!("tokens");
    let parallel = s.post(&path, parallel);
    s.delete(&format!("{ALIAS}/credits/top_ups/{}", id(&current)));
    assert_eq!(s.get(&path)["data"], json!([parallel]));
    assert_eq!(s.balance(&c)["pending_payment_balance"], 0);
    assert_eq!(
        s.invoices()
            .iter()
            .filter(|v| v["status"] == "void")
            .count(),
        1
    );
    let mut replacement = rule();
    replacement["currency"] = json!("tokens");
    replacement["active_from"] = json!("2026-03-02T00:00:00Z");
    let future = s.post(&path, replacement);
    assert_eq!(
        s.get(&format!("{ALIAS}/credits/top_ups"))["data"],
        json!([future])
    );
    assert!(s.invoices().iter().all(|v| v["status"] == "void"));
    s.control(json!({"op":"advance","to":"2026-03-02T00:00:00Z"}));
    assert_eq!(
        s.invoices()
            .iter()
            .filter(|v| v["status"] == "issued")
            .count(),
        1
    );
    s.delete(&format!("{path}/{}", id(&future)));
    assert!(s.invoices().iter().all(|v| v["status"] == "void"));
    assert_eq!(s.get(&path)["data"], json!([]));
}

#[test]
fn purchase_deletion_branches_and_frozen_usage_invoice() {
    let s = Server::open(None);
    let c = s.customer(NAME);
    let cust = c.trim_start_matches("/customers/");
    let p = format!("{c}/credits");
    let invalid = s.call(
        "POST",
        &format!("{p}/ledger_entry"),
        json!({"entry_type":"increment","currency":"USD","amount":10,"per_unit_cost_basis":"0.40"}),
        &[],
        400,
    );
    parity_47::constraint(&invalid.body, "Invalid ledger operation");
    assert_eq!(
        s.get(&format!("{p}/ledger?currency=USD"))["data"],
        json!([])
    );
    assert_eq!(s.get(&format!("{p}?currency=USD"))["data"], json!([]));
    assert_eq!(s.get("/invoices")["data"], json!([]));
    s.control(json!({"op":"checkpoint","label":"base"}));
    for status in ["draft", "issued", "paid"] {
        s.control(json!({"op":"restore","label":"base"}));
        let e=s.entry(&c,json!({"entry_type":"increment","currency":"USD","amount":10,"per_unit_cost_basis":"0.40",
            "invoice_settings":{"auto_collection":false,"mark_as_paid":status=="paid","net_terms":0,
                "invoice_date":if status=="draft"{"2026-03-03"}else{"2026-03-01"}}}));
        let invoice_id = id(&e["created_invoices"][0]);
        let invoice = format!("/invoices/{invoice_id}");
        let original = s.get(&invoice);
        assert_eq!(original["total"], "4.00");
        assert_eq!(
            s.get(&format!("/invoices?status={status}"))["data"],
            json!([original])
        );
        assert_eq!(s.get("/credit_notes")["data"], json!([]));
        let b = block(&e);
        let funding = format!("{b}/invoices");
        assert_eq!(s.get(&funding)["invoices"][0]["status"], status);
        let frozen = s
            .runtime()
            .transaction(|state| ledger::issue_arrears(state, cust, "15", "0"))
            .unwrap();
        assert_eq!(frozen["amount_due"], "5.00");
        let fallback = s.entry(
            &c,
            json!({"entry_type":"increment","currency":"USD","amount":12}),
        );
        let usage = format!("/invoices/{}", id(&frozen));
        assert_eq!(s.get(&usage), frozen);
        s.delete(&b);
        assert_eq!(s.get(&usage), frozen);
        let notes = s.get("/credit_notes");
        if status != "paid" {
            assert_eq!(notes["data"], json!([]));
        }
        let after = if status == "issued" { "void" } else { status };
        let funding_list = s.get(&format!("/invoices?status={after}"));
        if status == "draft" {
            assert_eq!(funding_list["data"], json!([]));
            s.call("GET", &invoice, Value::Null, &[], 404);
        } else {
            assert_eq!(funding_list["data"], json!([s.get(&invoice)]));
            assert_eq!(funding_list["data"][0]["id"], invoice_id);
        }
        let deleted = s.get(&b);
        assert_eq!(deleted["status"], "deleted");
        assert_eq!(deleted["balance"], 0);
        let error = s.call("PUT", &b, json!({"metadata":{"bad":"key"}}), &[], 404);
        assert_eq!(
            error.body,
            json!({"status":404, "title":"Ledger resource not found",
            "detail":"Ledger resource not found","type":"https://docs.withorb.com/reference/error-responses#404-resource-not-found"})
        );
        assert_eq!(s.get(&b), deleted);
        s.call("DELETE", &b, Value::Null, &[], 404);
        assert_eq!(s.get(&block(&fallback))["balance"], 2);
        let rows = s.get(&format!("{p}/ledger?currency=USD"));
        assert_eq!(rows["data"].as_array().unwrap().len(), 2);
        assert_eq!(rows["data"][0]["invoice_id"], frozen["id"]);
        assert_eq!(rows["data"][0]["actor"], Value::Null);
        assert!(
            rows["data"]
                .as_array()
                .unwrap()
                .iter()
                .all(|e| block(e) != b)
        );
        assert!(s.invoices().contains(&frozen));
        match status {
            "draft" => assert_eq!(s.get(&funding)["invoices"], json!([])),
            "issued" => assert_eq!(s.get(&funding)["invoices"][0]["status"], "void"),
            _ => {
                let tx = s.get(&format!("{c}/balance_transactions"));
                assert_eq!(notes["data"].as_array().unwrap().len(), 1);
                let note = &notes["data"][0];
                assert_eq!(note["type"], "refund");
                assert_eq!(note["total"], "4.00");
                assert_eq!(note["invoice_id"], invoice_id);
                assert_eq!(tx["data"][0]["credit_note"]["id"], note["id"]);
                assert_eq!(tx["data"][0]["action"], "credit_note_applied");
                assert_eq!(tx["data"][0]["amount"], "4.00");
                let docs = s.invoices();
                let paid = docs.iter().find(|v| v["status"] == "paid").unwrap();
                assert_eq!(
                    paid["credit_notes"][0]["id"],
                    tx["data"][0]["credit_note"]["id"]
                );
                assert_eq!(s.get(&c)["balance"], "4.00");
            }
        }
    }
}

#[test]
fn future_payment_gate_respects_dst_and_dry_run() {
    let s = Server::open(None);
    let customer = s.post(
        "/customers",
        json!({"external_customer_id":NAME,"name":"Synthetic",
        "email":"a@example.invalid","timezone":"America/Los_Angeles"}),
    );
    let c = format!("/customers/{}", id(&customer));
    let path = format!("{c}/credits/ledger_entry");
    let body = json!({"entry_type":"increment","amount":7,"effective_date":"2026-03-08",
        "expiry_date":"2026-03-09","per_unit_cost_basis":"0.25",
        "invoice_settings":{"require_successful_payment":true,"auto_collection":false,"net_terms":0}});
    let before = s.control(json!({"op":"inspect"}));
    let dry = s.call("POST", &path, body.clone(), &[("Dry-Run", "True")], 201);
    assert_eq!(dry.headers["orb-dry-run"], "true");
    assert!(s.invoices().is_empty());
    assert_eq!(before, s.control(json!({"op":"inspect"})));
    let e = s.entry(ALIAS, body);
    assert_eq!(dry.body, e);
    let b = block(&e);
    assert_eq!(s.get(&b)["effective_date"], "2026-03-08T08:00:00Z");
    assert_eq!(s.get(&b)["expiry_date"], "2026-03-09T07:00:00Z");
    let invoice = &s.invoices()[0];
    assert_eq!(invoice["status"], "draft");
    assert!(
        s.runtime()
            .transaction(|state| ledger::pay_invoice(state, id(invoice)))
            .is_err()
    );
    s.control(json!({"op":"advance","to":"2026-03-08T08:00:00Z"}));
    assert_eq!(s.invoices()[0]["status"], "issued");
    assert_eq!(s.balance(&c)["balance"], 0);
    assert_eq!(s.balance(&c)["pending_payment_balance"], 7);
    s.runtime()
        .transaction(|state| ledger::pay_invoice(state, id(invoice)))
        .unwrap();
    assert_eq!(s.balance(&c)["balance"], 7);
    s.control(json!({"op":"advance","to":"2026-03-09T07:00:00Z"}));
    assert_eq!(s.balance(&c)["balance"], 0);
    assert_eq!(s.get(&b)["balance"], 0);
}

#[test]
fn cash_time_bounds_negative_and_excess_with_outbox_links() {
    let s = Server::open(None);
    let c = s.customer(NAME);
    let cust = c.trim_start_matches("/customers/");
    let p = format!("{c}/balance_transactions");
    let tx = s.cash(&c, "decrement", "4");
    assert_eq!(tx["ending_balance"], "-4.00");
    s.control(json!({"op":"advance","to":"2026-03-01T00:00:01Z"}));
    let issue = || {
        s.runtime()
            .transaction(|state| ledger::issue_arrears(state, cust, "55", "0"))
            .unwrap()
    };
    let neg = issue();
    assert_eq!(neg["amount_due"], "59.00");
    assert_eq!(s.get(&format!("/invoices/{}", id(&neg))), neg);
    assert_eq!(s.get(&c)["balance"], "0.00");
    let older = s.get(&format!("{p}?operation_time[lt]=2026-03-01T00:00:01Z"));
    assert_eq!(older["data"], json!([tx]));
    let rev = s
        .runtime()
        .transaction(|state| ledger::void_invoice(state, id(&neg)))
        .unwrap();
    assert_eq!(rev["customer_balance_transactions"][1]["type"], "decrement");
    assert_eq!(s.get(&c)["balance"], "-4.00");
    s.cash(&c, "increment", "74");
    let excess = issue();
    assert_eq!(excess["amount_due"], "0.00");
    assert_eq!(excess["status"], "paid");
    assert_eq!(s.get(&format!("/invoices/{}", id(&excess))), excess);
    assert_eq!(s.get(&c)["balance"], "15.00");
    let rows = s.get(&format!("{p}?operation_time[gte]=2026-03-01T00:00:01Z"));
    assert_eq!(rows["data"].as_array().unwrap().len(), 4);
    let events = s
        .runtime()
        .read(|state| Ok(serde_json::to_value(state)?["outbox"].clone()))
        .unwrap();
    for row in s.get(&p)["data"].as_array().unwrap() {
        assert_eq!(
            events
                .as_array()
                .unwrap()
                .iter()
                .filter(
                    |e| e["payload"]["type"] == "customer.balance_transaction_created"
                        && e["payload"]["properties"]["balance_transaction"] == *row
                )
                .count(),
            1
        );
    }
    s.call(
        "GET",
        &format!("{ALIAS}/balance_transactions"),
        Value::Null,
        &[],
        404,
    );
}

#[test]
fn invalid_inputs_leave_funding_rules_and_outbox_unchanged() {
    let s = Server::open(None);
    let c = s.customer(NAME);
    let path = format!("{c}/credits/ledger_entry");
    let rules = format!("{c}/credits/top_ups");
    let active = s.post(&rules, rule());
    let before = s.control(json!({"op":"inspect"}));
    for patch in [
        json!({"currency":"EUR"}),
        json!({"amount":"0"}),
        json!({"expires_after_unit":"day"}),
        json!({"threshold":"invalid"}),
        json!({"active_from":"2026-02-18T23:59:59Z"}),
        json!({"invoice_settings":{"auto_collection":true,"net_terms":-1}}),
        json!({"invoice_settings":{"auto_collection":true,"net_terms":0,"mark_as_paid":true}}),
    ] {
        let mut bad = rule();
        bad.as_object_mut()
            .unwrap()
            .extend(patch.as_object().unwrap().clone());
        s.call("POST", &rules, bad, &[], 400);
    }
    for patch in [
        json!({"currency":"EUR"}),
        json!({"amount":-2}),
        json!({"per_unit_cost_basis":"0.1"}),
        json!({"expiry_date":"2026-02-27"}),
        json!({"invoice_settings":{"auto_collection":false,"net_terms":1}}),
        json!({"per_unit_cost_basis":"1","invoice_settings":{"auto_collection":false}}),
        json!({"per_unit_cost_basis":"1","invoice_settings":{"auto_collection":false,"payment_external_id":"offline","net_terms":1}}),
        json!({"per_unit_cost_basis":"1","invoice_settings":{"auto_collection":false,"net_terms":1,"custom_due_date":"2026-03-05"}}),
    ] {
        let mut bad = grant(2);
        bad.as_object_mut()
            .unwrap()
            .extend(patch.as_object().unwrap().clone());
        s.call("POST", &path, bad, &[], 400);
    }
    for amount in ["-3", "1.001", "0", "2a"] {
        s.call(
            "POST",
            &format!("{c}/balance_transactions"),
            json!({"amount":amount,"type":"increment"}),
            &[],
            400,
        );
    }
    assert_eq!(s.control(json!({"op":"inspect"})), before);
    assert_eq!(s.get(&rules)["data"], json!([active]));
    assert_eq!(s.invoices().len(), 1);
    assert_eq!(s.balance(&c)["pending_payment_balance"], 10);
    let inv = &s.invoices()[0];
    s.runtime()
        .transaction(|state| ledger::void_invoice(state, id(inv)))
        .unwrap();
    assert_eq!(s.balance(&c)["pending_payment_balance"], 0);
    assert_eq!(s.get(&rules)["data"], json!([]));
    assert_eq!(s.invoices()[0]["status"], "void");
}

#[test]
fn manual_priority_decimal_overdraft_and_isolation() {
    let s = Server::open(None);
    let c = s.customer(NAME);
    let p = format!("{c}/credits/ledger");
    let paid=s.entry(&c,json!({"entry_type":"increment","amount":0.3,"expiry_date":"2026-03-04",
        "per_unit_cost_basis":"0.5","invoice_settings":{"auto_collection":false,"custom_due_date":"2026-03-06"}}));
    let free = s.entry(
        &c,
        json!({"entry_type":"increment","amount":0.1,"expiry_date":"2026-03-04"}),
    );
    let early = s.entry(
        &c,
        json!({"entry_type":"increment","amount":0.2,"expiry_date":"2026-03-02"}),
    );
    let scoped = s.entry(
        &c,
        json!({"entry_type":"increment","amount":0.4,
        "filters":[{"field":"item_id","operator":"excludes","values":["item_b"]}]}),
    );
    let debit = s.entry(&c, json!({"entry_type":"decrement","amount":1.1}));
    assert_eq!(debit["ending_balance"], json!(-0.1));
    assert_eq!(s.balance(&c)["balance"], 0);
    let rows = s.get(&format!("{p}?entry_type=decrement"));
    for (i, e) in [paid, free, early, scoped].into_iter().enumerate() {
        assert_eq!(rows["data"][i + 1]["credit_block"], e["credit_block"]);
    }
    assert_eq!(s.entry(&c, grant(1))["ending_balance"], json!(0.9));
    assert_eq!(s.balance(&c)["balance"], 1);
    let second = s.customer("second");
    assert_eq!(s.balance(&second)["balance"], 0);
    s.delete(&c);
    s.call("GET", &block(&rows["data"][2]), Value::Null, &[], 404);
    s.call("GET", &p, Value::Null, &[], 404);
}

#[test]
fn rule_replay_expiry_and_pending_block_deletion() {
    let s = Server::open(None);
    let c = s.customer(NAME);
    let path = format!("{c}/credits/top_ups");
    let mut body = rule();
    body["expires_after"] = json!(1);
    body["expires_after_unit"] = json!("month");
    let headers = [("Idempotency-Key", "monthly")];
    let created = s.call("POST", &path, body.clone(), &headers, 201);
    let replay = s.call("POST", &path, body, &headers, 201);
    assert_eq!(replay.headers["idempotent-replayed"], "true");
    assert_eq!(created.body, replay.body);
    assert_eq!(s.invoices().len(), 1);
    let inv = &s.invoices()[0];
    s.runtime()
        .transaction(|state| ledger::pay_invoice(state, id(inv)))
        .unwrap();
    let balance = s.balance(&c);
    assert_eq!(balance["next_expiry_date"], "2026-04-01T00:00:00Z");
    assert_eq!(balance["next_expiry_balance"], 10);
    s.control(json!({"op":"advance","to":"2026-04-01T00:00:00Z"}));
    assert_eq!(s.balance(&c)["pending_payment_balance"], 10);
    let rows = s.get(&format!("{c}/credits"));
    let pending = &rows["data"][0];
    assert_eq!(pending["status"], "pending_payment");
    assert_eq!(pending["credit_block_source"], "top_up");
    assert_eq!(pending["expiry_date"], "2026-05-01T00:00:00Z");
    s.delete(&format!("/credit_blocks/{}", id(pending)));
    assert_eq!(s.get(&path)["data"], json!([]));
    assert_eq!(s.balance(&c)["pending_payment_balance"], 0);
    s.control(json!({"op":"advance","to":"2026-05-01T00:00:00Z"}));
    assert_eq!(s.invoices().len(), 2);
    assert!(s.invoices().iter().any(|v| v["status"] == "void"));
    let events = s
        .runtime()
        .read(|state| Ok(serde_json::to_value(state)?["outbox"].clone()))
        .unwrap();
    let increments: Vec<_> = events
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["payload"]["type"] == "customer.credit_ledger_incremented")
        .collect();
    assert_eq!(increments.len(), 2);
    let props = &increments[1]["payload"]["properties"];
    assert_eq!(props["block"]["balance"], "10");
    assert_eq!(props["block"]["id"], id(pending));
    assert_eq!(props["pricing_unit"]["id"], "credits");
}

#[test]
fn deletion_rebases_rows_after_delayed_funding_even_at_one_instant() {
    let s = Server::open(None);
    let c = s.customer(NAME);
    let pending = s.entry(
        &c,
        json!({"entry_type":"increment","amount":7,
        "per_unit_cost_basis":"1","invoice_settings":{"require_successful_payment":true,
        "auto_collection":false,"net_terms":0}}),
    );
    s.entry(&c, grant(3));
    s.runtime()
        .transaction(|state| ledger::pay_invoice(state, id(&pending["created_invoices"][0])))
        .unwrap();
    s.entry(&c, grant(4));
    s.delete(&block(&pending));
    let rows = s.get(&format!("{c}/credits/ledger"));
    assert_eq!(rows["data"][1]["starting_balance"], 0);
    assert_eq!(rows["data"][1]["ending_balance"], 3);
    assert_eq!(rows["data"][0]["starting_balance"], 3);
    assert_eq!(rows["data"][0]["ending_balance"], 7);
    assert_eq!(s.balance(&c)["balance"], 7);
}
