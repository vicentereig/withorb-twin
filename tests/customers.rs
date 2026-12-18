//! Offline loopback checks against the actual seven customer operations.
#![recursion_limit = "256"] // Full pinned invoice and subscription fixtures.
#[allow(dead_code)]
mod common;
#[allow(dead_code)]
#[path = "common/control.rs"]
mod control;
#[path = "customers/server.rs"]
mod server;

use common::{KEY, Options};
use serde_json::{Value, json};
use server::{Server, body, path, problem};

#[test]
fn minimal_customer_and_rejected_creates_leave_exact_list() {
    let s = Server::new(
        None,
        "synthetic",
        "test",
        json!({"timezone":"Europe/Madrid"}),
    );
    let ada = json!({"name":"Ada","email":"a@example.invalid"});
    let row = s.create(ada.clone());
    assert!(row["id"].as_str().is_some_and(|id| !id.is_empty()));
    assert_eq!(row["timezone"], "Europe/Madrid");
    assert_eq!(row["balance"], "0.00");
    assert_eq!(row["metadata"], json!({}));
    assert_eq!(row["hierarchy"], json!({"parent":null,"children":[]}));
    let read = s.get(&path(&row));
    assert_eq!(read.status, 200);
    assert_eq!(read.body, row);
    let before = s.get("/customers").body;
    assert_eq!(before["data"], json!([row]));
    for (field, value) in [
        ("name", json!("")),
        ("name", json!("a".repeat(501))),
        ("email", json!("broken")),
        ("unknown", json!(true)),
    ] {
        let mut invalid = ada.clone();
        invalid[field] = value;
        problem(
            s.send("POST", "/customers", invalid, &[]),
            400,
            "request-validation-errors",
        );
        assert_eq!(s.get("/customers").body, before);
        assert_eq!(s.events().len(), 1);
    }
    let shared = s.create(json!({"name":"é".repeat(500),"email":ada["email"]}));
    assert_ne!(shared["id"], row["id"]);
    assert_eq!(shared["email"], row["email"]);
    assert_eq!(s.get(&path(&shared)).body, shared);
}

#[test]
fn alias_decoded_once_metadata_merge_and_committed_changes() {
    let s = Server::start();
    let alias = "/customers/external_customer_id/a%2Fb%252F%2B%3F";
    let fields =
        json!({"external_customer_id":"a/b%2F+?","metadata":{"a":"keep","b":"old","missing":null}});
    let dry = s.send(
        "POST",
        "/customers",
        body(fields.clone()),
        &[("Dry-Run", "True")],
    );
    assert_eq!(dry.status, 201);
    assert_eq!(dry.headers["orb-dry-run"], "true");
    assert!(s.events().is_empty());
    problem(s.get(alias), 404, "resource-not-found");
    let row = s.create(fields.clone());
    let mut preview = dry.body;
    assert!(preview["portal_url"] != row["portal_url"]);
    preview["portal_url"] = row["portal_url"].clone();
    assert!(row == preview);
    let id = path(&row);
    assert_eq!(row["timezone"], "UTC");
    assert_eq!(row["balance"], "0.00");
    assert_eq!(row["metadata"], json!({"a":"keep","b":"old"}));
    assert_eq!(s.get(alias).body, row);
    problem(
        s.get("/customers/external_customer_id/a%2Fb%2F%2B%3F"),
        404,
        "resource-not-found",
    );
    problem(
        s.send("POST", "/customers", body(fields), &[]),
        400,
        "duplicate-resource-creation",
    );
    let change = json!({"metadata":{"b":null,"c":"new"}});
    let edited = s.send(
        "PUT",
        alias,
        change.clone(),
        &[("Idempotency-Key", "ignored")],
    );
    assert_eq!(edited.status, 200);
    assert_eq!(edited.body["metadata"], json!({"a":"keep","c":"new"}));
    assert_eq!(s.get(&id).body, edited.body);
    assert_eq!(s.edit(alias, change).body, edited.body);
    assert_eq!(
        s.events(),
        vec![
            json!({"type":"customer.created","customer":row,"properties":{}}),
            json!({"type":"customer.edited","customer":edited.body,
            "properties":{"previous_attributes":{"metadata":row["metadata"]}}}),
        ]
    );
    assert_eq!(
        s.edit(&id, json!({"metadata":null})).body["metadata"],
        json!({})
    );
    assert_eq!(s.get(alias).body["metadata"], json!({}));
    let before = s.get(&id).body;
    for (key, value) in [
        ("timezone", "Europe/Madrid"),
        ("id", "other"),
        ("balance", "3.45"),
    ] {
        let invalid = json!({"name":"rejected",(key):value});
        problem(s.edit(alias, invalid), 400, "request-validation-errors");
        assert_eq!(s.get(&id).body, before);
        assert_eq!(s.events().len(), 3);
    }
    problem(s.delete(alias), 404, "url-not-found");
    let other = s.create(json!({"external_customer_id":"A/b%2F+?"}));
    assert_ne!(other["id"], row["id"]);
    assert_eq!(
        s.get("/customers/external_customer_id/A%2Fb%252F%2B%3F")
            .body,
        other
    );
    assert_eq!(s.get(alias).body, before);
}

#[test]
fn empty_alias_rejection_preserves_the_first_assignment() {
    let s = Server::start();
    let invalid = json!({"external_customer_id":"","name":"Rejected"});
    problem(
        s.send("POST", "/customers", body(invalid.clone()), &[]),
        400,
        "request-validation-errors",
    );
    assert_eq!(s.get("/customers").body["data"], json!([]));
    assert!(s.events().is_empty());

    let row = s.create(json!({"external_customer_id":null}));
    let id = path(&row);
    let events = s.events();
    problem(s.edit(&id, invalid), 400, "request-validation-errors");
    assert_eq!(s.get(&id).body, row);
    assert_eq!(s.edit(&id, json!({"external_customer_id":null})).body, row);
    assert_eq!(s.events(), events);

    let assigned = s.edit(&id, json!({"external_customer_id":"✓+/%?"}));
    assert_eq!(assigned.status, 200);
    let alias = "/customers/external_customer_id/%E2%9C%93%2B%2F%25%3F";
    assert_eq!(s.get(alias).body, assigned.body);
    assert_eq!(s.edit(alias, json!({"name":"Updated"})).status, 200);
    assert_eq!(s.get(&id).body["name"], "Updated");
}

#[test]
fn tax_id_limits_are_atomic_on_create_and_both_edit_routes() {
    let s = Server::start();
    let ids = [
        ("US", "us_ein"),
        ("CA", "ca_bn"),
        ("CA", "ca_gst_hst"),
        ("CA", "ca_pst_bc"),
        ("CA", "ca_pst_mb"),
        ("CA", "ca_pst_sk"),
        ("CA", "ca_qst"),
        ("DE", "de_stn"),
        ("ES", "es_cif"),
        ("GB", "gb_vat"),
        ("FR", "eu_vat"),
    ]
    .map(|(country, kind)| json!({"type":kind,"country":country,"value":"synthetic"}));
    let row = s.create(json!({"external_customer_id":"tax","tax_ids":ids[..10]}));
    assert_eq!(row["tax_ids"].as_array().unwrap().len(), 10);
    assert_eq!(row["tax_id"], ids[1]);
    let id = path(&row);
    let alias = "/customers/external_customer_id/tax";
    let events = s.events();
    // The same type is invalid even across countries and nonadjacent entries.
    let duplicate = json!([ids[10], ids[0], {"type":"eu_vat","country":"DE","value":"other"}]);
    for invalid in [duplicate, json!(ids)] {
        let fields = json!({"name":"Rejected","tax_ids":invalid});
        problem(
            s.send("POST", "/customers", body(fields.clone()), &[]),
            400,
            "request-validation-errors",
        );
        assert_eq!(s.get("/customers").body["data"], json!([row]));
        assert_eq!(s.events(), events);
        for target in [&id[..], alias] {
            problem(
                s.edit(target, fields.clone()),
                400,
                "request-validation-errors",
            );
            assert_eq!(s.get(target).body, row);
            assert_eq!(s.events(), events);
        }
    }

    let replaced = s.edit(alias, json!({"tax_ids":ids[1..]}));
    assert_eq!(replaced.status, 200);
    assert_eq!(replaced.body["tax_ids"].as_array().unwrap().len(), 10);
    assert_ne!(replaced.body["tax_ids"], row["tax_ids"]);
    assert_eq!(s.get(&id).body, replaced.body);
}

#[test]
fn eu_vat_requires_a_jurisdiction_and_oss_requires_eu() {
    let s = Server::start();
    let tax =
        |country: &str, kind: &str| json!({"country":country,"type":kind,"value":"synthetic"});
    let alias = "/customers/external_customer_id/vat%3F";
    let invalid = tax("EU", "eu_vat");
    for registration in [&invalid, &tax("DE", "eu_oss_vat"), &tax("US", "eu_vat")] {
        let fields = json!({"external_customer_id":"vat?","tax_id":registration});
        problem(
            s.send("POST", "/customers", body(fields), &[]),
            400,
            "request-validation-errors",
        );
        assert_eq!(s.get("/customers").body["data"], json!([]));
        assert!(s.events().is_empty());
    }

    let oss = tax("EU", "eu_oss_vat");
    let row = s.create(json!({"external_customer_id":"vat?","tax_id":oss}));
    assert_eq!(row["tax_ids"], json!([oss]));
    let id = path(&row);
    let events = s.events();
    for target in [&id[..], alias] {
        let fields = json!({"name":"Rejected","metadata":{"changed":"yes"},"tax_ids":[invalid]});
        problem(s.edit(target, fields), 400, "request-validation-errors");
        assert_eq!(s.get(target).body, row);
        assert_eq!(s.events(), events);
    }

    let vat = tax("DE", "eu_vat");
    let updated = s.edit(alias, json!({"tax_ids":[vat]}));
    assert_eq!(updated.status, 200);
    assert_eq!(s.get(&id).body["tax_id"], vat);
}

#[test]
fn one_time_fields_contacts_tax_and_account_defaults() {
    let s = Server::new(
        None,
        "synthetic",
        "test",
        json!({"timezone":"Europe/Madrid"}),
    );
    let row = s.create(json!({"timezone":null}));
    let id = path(&row);
    assert_eq!(row["timezone"], "Europe/Madrid");
    let registered = s.create(
        json!({"timezone":"America/Los_Angeles","currency":"EUR","external_customer_id":"busy"}),
    );
    assert_eq!(registered["timezone"], "America/Los_Angeles");
    problem(
        s.edit(&id, json!({"external_customer_id":"busy"})),
        400,
        "duplicate-resource-creation",
    );
    let us = json!({"type":"us_ein","value":"synthetic","country":"US"});
    let ca = json!({"type":"ca_bn","value":"fixture","country":"CA"});
    let cc = |n| {
        (0..n)
            .map(|i| format!("cc{i}@example.invalid"))
            .collect::<Vec<_>>()
    };
    let edit = json!({"external_customer_id":"assigned","currency":"USD","additional_emails":cc(49),
        "billing_address":{"country":"US","city":"Test"},"auto_issuance":true,
        "email_delivery":true,"payment_provider":"stripe_charge","payment_provider_id":"fake",
        "accounting_sync_configuration":{},"reporting_configuration":{"exempt":true},
        "tax_configuration":{"tax_provider":"stripe","tax_exempt":true,"automatic_tax_enabled":true},
        "tax_ids":[us,ca]});
    let changed = s.edit(&id, edit.clone());
    assert_eq!(changed.status, 200, "{changed:?}");
    let expected = changed.body;
    assert_eq!(expected["tax_id"], ca);
    assert_eq!(expected["tax_ids"], json!([ca, us]));
    assert_eq!(expected["auto_collection"], true);
    assert_eq!(expected["exempt_from_automated_tax"], true);
    assert_eq!(expected["automatic_tax_enabled"], true);
    assert_eq!(
        expected["billing_address"],
        json!({"country":"US","city":"Test","line1":null,"line2":null,"state":null,"postal_code":null})
    );
    assert_eq!(expected["additional_emails"], json!(cc(49)));
    assert_eq!(
        s.get("/customers/external_customer_id/assigned").body,
        expected
    );
    assert_eq!(s.edit(&id, edit).body, expected);
    let events = s.events();
    for invalid in [
        json!({"external_customer_id":null}),
        json!({"external_customer_id":"other","metadata":{"a":"new"}}),
        json!({"currency":null}),
        json!({"currency":"EUR"}),
        json!({"timezone":"UTC"}),
        json!({"name":null}),
        json!({"email":null}),
        json!({"email":"no"}),
        json!({"tax_id":{"type":"ca_bn","country":"DE","value":"123"}}),
        json!({"tax_configuration":{"tax_exempt":true}}),
        json!({"tax_configuration":{"tax_provider":"avalara"}}),
        json!({"shipping_address":{"country":""}}),
        json!({"metadata":{"a":1}}),
        json!({"default_payment_method_id":"other"}),
        json!({"id":"new"}),
        json!({"balance":"42"}),
    ] {
        let r = s.edit(&id, invalid.clone());
        assert_eq!(r.status, 400, "{invalid} {r:?}");
        assert_eq!(s.get(&id).body, expected);
    }
    for mut invalid in [
        json!({"additional_emails":cc(50)}),
        json!({"additional_emails":["not-an-email"]}),
        json!({"additional_emails":["a@example.invalid","a@example.invalid"]}),
        json!({"tax_id":us,"tax_ids":[ca]}),
    ] {
        invalid["name"] = json!("rejected");
        problem(s.edit(&id, invalid), 400, "request-validation-errors");
        assert_eq!(
            s.get("/customers/external_customer_id/assigned").body,
            expected
        );
        assert_eq!(s.events(), events);
    }
    for invalid in [
        json!({"timezone":"Other/Fake"}),
        json!({"currency":"ZZZ"}),
        json!({"payment_provider":"adyen"}),
        json!({"tax_id":us,"tax_ids":null}),
        json!({"additional_emails":cc(50)}),
    ] {
        assert_eq!(
            s.send("POST", "/customers", body(invalid.clone()), &[])
                .status,
            400,
            "{invalid}"
        );
    }
    assert_eq!(s.events(), events);
    assert_eq!(
        s.edit(&id, json!({"tax_id":us})).body["tax_ids"],
        json!([us])
    );
    let cleared = s.edit(&id,json!({"tax_ids":null,"additional_emails":null,"billing_address":null,"tax_configuration":null})).body;
    assert_eq!(cleared["tax_ids"], json!([]));
    assert!(cleared["tax_id"].is_null() && cleared["billing_address"].is_null());
    assert_eq!(cleared["additional_emails"], json!([]));
}

#[test]
fn hierarchy_is_gated_atomic_and_limited_to_one_level_and_one_hundred() {
    let off = Server::start();
    problem(
        off.send(
            "POST",
            "/customers",
            body(json!({"hierarchy":{"parent_customer_id":"disabled"}})),
            &[],
        ),
        404,
        "feature-not-available",
    );
    assert!(off.events().is_empty());
    assert_eq!(off.get("/customers").body["data"], json!([]));
    let s = Server::new(
        None,
        "synthetic",
        "test",
        json!({"flags":{"customer_hierarchy":true}}),
    );
    let children: Vec<_> = (0..101)
        .map(|i| s.create(json!({"external_customer_id":format!("child{i}")}))["id"].clone())
        .collect();
    let parent = s.create(json!({"hierarchy":{"child_customer_ids":children[..99]}}));
    let other = s.create(json!({}));
    let first = path(&parent);
    let second = path(&other);
    let add = |ids: Value| json!({"hierarchy":{"child_customer_ids":ids}});
    assert_eq!(
        parent["hierarchy"]["children"].as_array().unwrap().len(),
        99
    );
    let last = format!("/customers/{}", children[99].as_str().unwrap());
    assert_eq!(
        s.edit(
            &last,
            json!({"hierarchy":{"parent_customer_id":parent["id"]}})
        )
        .status,
        200
    );
    assert_eq!(
        s.edit(&first, json!({"external_customer_id":"parent"}))
            .status,
        200
    );
    let parent_ref = json!({"id":parent["id"],"external_customer_id":"parent"});
    let hundredth = s.get(&last).body;
    assert_eq!(hundredth["hierarchy"]["parent"], parent_ref);
    let spare_alias = "/customers/external_customer_id/child100";
    let spare = s.get(spare_alias).body;
    assert_eq!(spare["id"], children[100]);
    assert_eq!(spare["hierarchy"], json!({"parent":null,"children":[]}));
    let full = s.get(&first).body;
    assert_eq!(full["hierarchy"]["children"].as_array().unwrap().len(), 100);
    for (i, child) in children[..100].iter().enumerate() {
        let alias = format!("child{i}");
        let members = full["hierarchy"]["children"].as_array().unwrap();
        assert!(members.contains(&json!({"id":child,"external_customer_id":alias})));
        let row = s
            .get(&format!("/customers/external_customer_id/{alias}"))
            .body;
        assert_eq!(row["id"], *child);
        assert_eq!(row["hierarchy"]["parent"], parent_ref);
    }
    let before = s.control(json!({"op":"inspect"}));
    // Reserve an alias and link a free child before the already claimed one.
    // The failed edit must roll back both changes.
    let mut mixed = add(json!([children[100], children[99]]));
    mixed["external_customer_id"] = json!("available");
    for (target, mut edit) in [
        (&first, add(json!([children[100]]))),
        (&second, mixed),
        (&second, add(json!([parent["id"]]))),
        (&last, add(json!([children[100]]))),
        (&second, add(json!([other["id"]]))),
    ] {
        edit["name"] = json!("rejected");
        problem(s.edit(target, edit), 400, "constraint-violation");
        assert_eq!(s.get(&first).body, full);
        assert_eq!(s.get(&second).body, other);
        assert_eq!(s.get(&last).body, hundredth);
        assert_eq!(s.get(spare_alias).body, spare);
        problem(
            s.get("/customers/external_customer_id/available"),
            404,
            "resource-not-found",
        );
        assert_eq!(s.control(json!({"op":"inspect"})), before);
    }
    let fresh = s.create(json!({"external_customer_id":"available"}));
    assert_eq!(
        s.get("/customers/external_customer_id/available").body,
        fresh
    );
    assert_eq!(s.delete(&last).status, 204);
    assert_eq!(
        s.edit(&first, add(json!([children[100]]))).body["hierarchy"]["children"]
            .as_array()
            .unwrap()
            .len(),
        100
    );
    assert_eq!(s.get(spare_alias).body["hierarchy"]["parent"], parent_ref);
}

#[path = "customers/deletion.rs"]
mod deletion;

#[test]
fn tied_pagination_filters_scoped_aliases_and_cursors() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("scope.sqlite");
    let s = Server::new(Some(&db), "a", "test", json!({}));
    let mut ids = Vec::new();
    for i in 0..21 {
        let row = s.create(json!({"external_customer_id":format!("alias{i}")}));
        ids.push(row["id"].as_str().unwrap().to_string());
    }
    ids.sort();
    ids.reverse();
    let first = s.get("/customers").body;
    assert_eq!(first["data"].as_array().unwrap().len(), 20);
    assert_eq!(first["pagination_metadata"]["has_more"], true);
    let cursor = first["pagination_metadata"]["next_cursor"]
        .as_str()
        .unwrap();
    let next = format!("/customers?cursor={cursor}");
    let last = s.get(&next).body;
    assert_eq!(
        last["pagination_metadata"],
        json!({"next_cursor":null,"has_more":false})
    );
    let actual: Vec<_> = [&first, &last]
        .iter()
        .flat_map(|page| page["data"].as_array().unwrap())
        .map(|r| r["id"].as_str().unwrap())
        .collect();
    assert_eq!(actual, ids);
    for (account, mode) in [("b", "test"), ("a", "live")] {
        let other = Server::new(Some(&db), account, mode, json!({}));
        assert_eq!(other.get("/customers").body["data"], json!([]));
        other.create(json!({"external_customer_id":"alias0"}));
        problem(
            other.get(&path(&first["data"][0])),
            404,
            "resource-not-found",
        );
        problem(other.get(&next), 400, "request-validation-errors");
    }
    s.control(json!({"op":"advance","to":"2026-03-01T00:00:01Z"}));
    let newest = s.create(json!({}));
    assert_eq!(s.get("/customers?limit=1").body["data"], json!([newest]));
    let t = "2026-03-01T01:00:00%2B01:00";
    let exact = s
        .get(&format!(
            "/customers?limit=21&created_at[gte]={t}&created_at[lt]=2026-03-01T00:00:01Z"
        ))
        .body;
    assert_eq!(
        exact["data"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["id"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ids
    );
    assert_eq!(exact["pagination_metadata"]["next_cursor"], Value::Null);
    for query in [
        "limit=0",
        "limit=101",
        "cursor=bad",
        "created_at[gt]=bad",
        &format!("cursor={cursor}&created_at[gte]={t}"),
    ] {
        problem(
            s.get(&format!("/customers?{query}")),
            400,
            "request-validation-errors",
        );
    }
}

#[test]
fn each_timestamp_bound_filters_before_paging_across_ties() {
    let s = Server::start();
    let mut groups = Vec::new();
    for second in 0..3 {
        s.control(json!({"op":"advance","to":format!("2026-03-01T00:00:0{second}Z")}));
        let mut ids = (0..3)
            .map(|_| s.create(json!({}))["id"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>();
        ids.sort_unstable_by(|a, b| b.cmp(a));
        groups.push(ids);
    }
    let [older, tied, newer] = &groups[..] else {
        unreachable!()
    };
    for (op, expected) in [
        ("gte", [newer.as_slice(), tied].concat()),
        ("gt", newer.clone()),
        ("lte", [tied.as_slice(), older].concat()),
        ("lt", older.clone()),
    ] {
        let base = format!("/customers?limit=2&created_at%5B{op}%5D=2026-03-01T01:00:01%2B01:00");
        let mut target = base.clone();
        for (page, chunk) in expected.chunks(2).enumerate() {
            let r = s.get(&target);
            assert_eq!(r.status, 200);
            let actual: Vec<_> = r.body["data"]
                .as_array()
                .unwrap()
                .iter()
                .map(|r| r["id"].as_str().unwrap())
                .collect();
            assert_eq!(actual, chunk, "{op} page {page}");
            let meta = &r.body["pagination_metadata"];
            if (page + 1) * 2 < expected.len() {
                assert_eq!(meta["has_more"], true);
                target = format!("{base}&cursor={}", meta["next_cursor"].as_str().unwrap());
            } else {
                assert_eq!(*meta, json!({"has_more":false,"next_cursor":null}));
            }
        }
    }
}

#[test]
fn real_create_in_flight_conflict_replay_expiry_and_revocation() {
    use std::{
        io::{BufRead, BufReader, Read, Write},
        net::TcpStream,
        time::Duration,
    };
    let s = Server::new(
        None,
        "synthetic",
        "test",
        json!({"keys":[KEY,"twin-reader"],"permissions":{"twin-reader":{"resources":{"customers":"read"}}}}),
    );
    let key = "a".repeat(64);
    let keyed = |data: Value| s.send("POST", "/customers", data, &[("Idempotency-Key", &key)]);
    let data = body(json!({}));
    let raw = data.to_string();
    let host = s
        .base
        .strip_prefix("http://")
        .unwrap()
        .strip_suffix("/v1")
        .unwrap();
    let mut socket = TcpStream::connect(host).unwrap();
    socket
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    write!(socket,"POST /v1/customers HTTP/1.1\r\nHost: {host}\r\nAuthorization: Bearer {KEY}\r\nIdempotency-Key: {key}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nExpect: 100-continue\r\nConnection: close\r\n\r\n",raw.len()).unwrap();
    let mut upload = BufReader::new(socket);
    let mut line = String::new();
    upload.read_line(&mut line).unwrap();
    assert_eq!(line, "HTTP/1.1 100 Continue\r\n");
    problem(keyed(data.clone()), 409, "resource-conflict");
    assert!(s.events().is_empty());
    upload.get_mut().write_all(raw.as_bytes()).unwrap();
    let mut response = String::new();
    upload.read_to_string(&mut response).unwrap();
    let (headers, original) = response.trim_start().split_once("\r\n\r\n").unwrap();
    assert!(headers.starts_with("HTTP/1.1 201"));
    let original: Value = serde_json::from_str(original).unwrap();
    assert_eq!(
        s.call(
            "/customers",
            Options {
                key: Some("twin-reader"),
                method: "POST",
                headers: &[("Idempotency-Key", &key)],
                body: Some(data.clone())
            }
        )
        .status,
        403
    );
    problem(
        s.send(
            "POST",
            "/customers",
            data.clone(),
            &[("Idempotency-Key", &"x".repeat(65))],
        ),
        400,
        "request-validation-errors",
    );
    problem(
        s.send(
            "POST",
            "/customers",
            data.clone(),
            &[("Dry-Run", "True"), ("Idempotency-Key", &key)],
        ),
        400,
        "request-validation-errors",
    );
    s.control(json!({"op":"advance","to":"2026-03-02T23:59:59.999999999Z"}));
    let replay = keyed(data.clone());
    assert_eq!(replay.status, 201);
    assert_eq!(replay.body, original);
    assert_eq!(replay.headers["idempotent-replayed"], "true");
    problem(
        keyed(body(json!({"metadata":null}))),
        409,
        "resource-conflict",
    );
    assert_eq!(s.events().len(), 1);
    assert_eq!(s.get("/customers").body["data"], json!([original]));
    s.control(json!({"op":"advance","to":"2026-03-03T00:00:00Z"}));
    let second = keyed(data.clone());
    assert_eq!(second.status, 201);
    assert_ne!(second.body["id"], original["id"]);
    assert!(!second.headers.contains_key("idempotent-replayed"));
    s.control(json!({"op":"revoke","key":KEY}));
    let denied = keyed(data);
    assert!(!denied.headers.contains_key("idempotent-replayed"));
    problem(denied, 401, "authentication-error");
    assert_eq!(s.events().len(), 2);
    let rows = s.call(
        "/customers",
        Options {
            key: Some("twin-reader"),
            ..Default::default()
        },
    );
    assert_eq!(rows.body["data"], json!([second.body, original]));
}

#[test]
fn keyed_replay_after_cleanup_cannot_recreate_or_release_an_alias() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("replay.sqlite");
    let open = || Server::new(Some(&db), "synthetic", "test", json!({}));
    let s = open();
    let data = body(json!({"external_customer_id":"retained"}));
    let headers = [("Idempotency-Key", "create-once")];
    let create = |s: &Server| s.send("POST", "/customers", data.clone(), &headers);
    s.control(json!({"op":"arrange","operation":"http","outcomes":["rejection"]}));
    problem(create(&s), 429, "too-many-requests");
    let original = create(&s);
    assert_eq!(original.status, 201);
    assert_eq!(s.delete(&path(&original.body)).status, 204);
    s.control(json!({"op":"drain","limit":100}));
    drop(s);
    let s = open();
    let replay = create(&s);
    assert_eq!(replay.status, 201);
    assert_eq!(replay.headers["idempotent-replayed"], "true");
    assert_eq!(replay.body, original.body);
    assert_eq!(s.get("/customers").body["data"], json!([]));
    problem(
        s.get("/customers/external_customer_id/retained"),
        404,
        "resource-not-found",
    );
    problem(
        s.send("POST", "/customers", data.clone(), &[]),
        400,
        "duplicate-resource-creation",
    );
    assert_eq!(s.events().len(), 1);
}

#[test]
fn provider_fixtures_require_live_setup_and_customer_owned_methods() {
    let s = Server::new(
        None,
        "synthetic",
        "live",
        json!({"providers":{"stripe_charge":{"configured":true}}}),
    );
    let fields = json!({"payment_provider":"adyen","payment_provider_id":"fixture"});
    problem(
        s.send("POST", "/customers", body(fields), &[]),
        400,
        "constraint-violation",
    );
    let row = s.create(json!({"payment_provider":"stripe_charge","payment_provider_id":"fixture"}));
    assert_eq!(row["auto_collection"], true);
    let other = s.create(json!({}));
    s.seed(|state| {
        state.resources.insert(
            "customer.billing_entity.seller".into(),
            json!({"active":true}),
        );
        state.resources.insert(
            "customer.payment_method.method".into(),
            json!({
                "id":"method","payment_method_type":"card","provider_type":"stripe",
                "external_payment_method_id":"fixture","customer_id":row["id"],"default":false,
                "created_at":row["created_at"]
            }),
        );
    });
    let changes = json!({"billing_entity_id":"seller","default_payment_method_id":"method"});
    problem(
        s.edit(&path(&other), changes.clone()),
        400,
        "constraint-violation",
    );
    assert_eq!(s.get(&path(&other)).body, other);
    let updated = s.edit(&path(&row), changes);
    assert_eq!(updated.status, 200);
    assert_eq!(updated.body["default_payment_method"]["id"], "method");
    assert_eq!(updated.body["billing_entity_id"], "seller");
    let clear = s.edit(
        &path(&row),
        json!({"billing_entity_id":null,"default_payment_method_id":null}),
    );
    assert_eq!(clear.body, row);
    let events = s.events();
    assert_eq!(
        events.last().unwrap()["properties"]["previous_attributes"],
        json!({
            "billing_entity_id":"seller","default_payment_method_id":"method"
        })
    );
}

#[path = "customers/billing.rs"]
mod billing;
