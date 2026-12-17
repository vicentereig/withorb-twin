use super::*;

fn purchase(s: &Server, c: &str, amount: i32) -> Value {
    s.entry(
        c,
        json!({
            "entry_type":"increment","amount":amount,"per_unit_cost_basis":"1",
            "invoice_settings":{"net_terms":0,"auto_collection":false}
        }),
    )
}

fn reverse(s: &Server, invoice: &Value) {
    let void = || {
        s.runtime()
            .transaction(|state| ledger::void_invoice(state, id(invoice)))
    };
    assert_eq!(void().unwrap()["status"], "void");
    assert!(void().is_err());
}

fn transfer_two(s: &Server, c: &str, grant: &Value) {
    s.entry(
        c,
        json!({
            "entry_type":"expiration_change","amount":2,"block_id":id(&grant["credit_block"]),
            "target_expiry_date":"2026-03-10"
        }),
    );
}

#[test]
fn funding_void_prevents_restoring_partial_and_fully_spent_blocks_after_restart() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("void.sqlite");
    let s = Server::open(Some(&db));
    let c = s.customer(NAME);
    let entry = purchase(&s, &c, 6);
    transfer_two(&s, &c, &entry);
    // The expiring transfer is exhausted first. The original retains two.
    s.entry(ALIAS, spend(4));
    assert_eq!(s.get(&block(&entry))["balance"], 2);
    reverse(&s, &entry["created_invoices"][0]);
    drop(s);

    let s = Server::open(Some(&db));
    let before = s.get(&format!("{c}/credits/ledger"));
    let blocks = s.get(&format!("{c}/credits?include_all_blocks=true"));
    let blocks = blocks["data"].as_array().unwrap();
    assert_eq!(blocks.len(), 2);
    for b in blocks {
        let funding = s.get(&format!("/credit_blocks/{}/invoices", id(b)));
        assert_eq!(funding["invoices"][0]["status"], "void");
        assert_eq!(funding["block"]["balance"], 0);
        s.call(
            "POST",
            &format!("{ALIAS}/credits/ledger_entry"),
            json!({"entry_type":"amendment","amount":2,"block_id":id(b)}),
            &[],
            400,
        );
    }
    assert_eq!(s.balance(&c)["balance"], 0);
    assert_eq!(s.get(&format!("{c}/credits/ledger")), before);
}

#[test]
fn manual_invoice_void_triggers_one_gated_purchase_and_own_void_disables_it() {
    let s = Server::open(None);
    let c = s.customer(NAME);
    s.entry(&c, grant(5));
    let entry = purchase(&s, &c, 1);
    let path = format!("{c}/credits/top_ups");
    let active = s.post(&path, rule());
    assert_eq!(s.invoices().len(), 1);
    reverse(&s, &entry["created_invoices"][0]);
    s.control(json!({"op":"drain","limit":100}));
    assert_eq!(s.get(&path)["data"], json!([active]));
    let summary = s.balance(ALIAS);
    assert_eq!(summary["balance"], 5);
    assert_eq!(summary["pending_payment_balance"], 10);
    let rows = s.get(&format!("{c}/credits/ledger"));
    for (i, kind) in ["increment", "void", "void_initiated"].iter().enumerate() {
        assert_eq!(rows["data"][i]["entry_type"], *kind);
        assert_eq!(rows["data"][i]["actor"], Value::Null);
    }
    let invoice = &rows["data"][0]["created_invoices"][0];
    assert_eq!(invoice["amount_due"], "2.00");
    reverse(&s, invoice);
    assert_eq!(s.balance(&c)["pending_payment_balance"], 0);
    assert_eq!(s.get(&path)["data"], json!([]));
    assert_eq!(s.invoices().len(), 2);
    assert!(s.invoices().iter().all(|v| v["status"] == "void"));
}

#[test]
fn transferred_funding_void_evaluates_only_once_even_below_threshold() {
    let s = Server::open(None);
    let c = s.customer(NAME);
    let entry = purchase(&s, &c, 6);
    transfer_two(&s, &c, &entry);
    let mut config = rule();
    config["amount"] = json!("1");
    config["invoice_settings"]["require_successful_payment"] = json!(false);
    s.post(&format!("{c}/credits/top_ups"), config);
    reverse(&s, &entry["created_invoices"][0]);
    assert_eq!(s.balance(&c)["balance"], 1);
    assert_eq!(s.invoices().len(), 2);
    let rows = s.get(&format!("{c}/credits/ledger"));
    assert_eq!(rows["data"][0]["entry_type"], "increment");
    assert_eq!(rows["data"][0]["starting_balance"], 0);
}

#[test]
fn void_returns_only_cash_applied_before_an_intervening_adjustment() {
    let s = Server::open(None);
    let c = s.customer(NAME);
    s.cash(&c, "increment", "1.25");
    let entry = s.entry(&c, json!({
        "entry_type":"increment","amount":10,"per_unit_cost_basis":"0.20",
        "invoice_settings":{"net_terms":0,"auto_collection":false,"require_successful_payment":true}
    }));
    let invoice = &entry["created_invoices"][0];
    assert_eq!(invoice["amount_due"], "0.75");
    s.cash(&c, "decrement", "0.50");
    reverse(&s, invoice);
    assert_eq!(s.balance(&c)["pending_payment_balance"], 0);
    assert_eq!(s.get(&c)["balance"], "0.75");
    let rows = s.get(&format!("{c}/balance_transactions"));
    assert_eq!(rows["data"].as_array().unwrap().len(), 4);
    assert_eq!(rows["data"][0]["amount"], "1.25");
    assert_eq!(rows["data"][0]["invoice"]["id"], id(invoice));
    assert_eq!(rows["data"][0]["invoice"], rows["data"][2]["invoice"]);
}

#[test]
fn original_writer_survives_split_replay_revocation_restart_and_reassignment() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("writers.sqlite");
    let keys = [common::KEY, "twin-secondary"];
    let s = Server::with_keys(Some(&db), &keys);
    let c = s.customer(NAME);
    let first = s.entry(&c, grant(2));
    s.entry(&c, grant(6));
    let path = format!("{ALIAS}/credits/ledger_entry");
    let headers = [("Idempotency-Key", "spend")];
    let debit = common::request(
        &s.base,
        &path,
        common::Options {
            method: "POST",
            key: Some(keys[1]),
            headers: &headers,
            body: Some(spend(5)),
        },
    )
    .unwrap();
    assert_eq!(debit.status, 201);
    let writer = &debit.body["actor"];
    assert_eq!(writer["type"], "api_key");
    assert_ne!(id(writer), id(&first["actor"]));
    s.control(json!({"op":"revoke","key":keys[1]}));
    drop(s);

    let s = Server::with_keys(Some(&db), &keys);
    let replay = s.call("POST", &path, spend(5), &headers, 201);
    assert_eq!(replay.headers["idempotent-replayed"], "true");
    assert_eq!(replay.body, debit.body);
    assert_eq!(s.entry(&c, grant(1))["actor"], first["actor"]);
    for deleted in [false, true] {
        if deleted {
            s.delete(&block(&first));
        }
        let rows = s.get(&format!("{c}/credits/ledger?entry_type=decrement"));
        let draws = rows["data"].as_array().unwrap();
        assert_eq!(draws.len(), 2);
        assert!(draws.iter().all(|row| &row["actor"] == writer));
        assert!(keys.iter().all(|key| !rows.to_string().contains(key)));
    }
}
