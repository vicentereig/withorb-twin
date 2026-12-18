//! Local provisioning and an independent mapping GET are outside the 11 steps.
//! The default twin has synthetic seller gateways. We require no mapping for
//! this payer, no legacy provider, and no configured provider or export override.
use crate::{
    SCENARIO, STEPS, balance_observation::Observation, common::Options, control::Client, manifest,
    requests, sanitize::Projection, strict,
};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};

const NAMESPACE: &str = "synthetic-capture-retry";
const PAYER: &str = "synthetic-capture-retry-payer";

fn clean() -> Client {
    Client::start(
        None,
        json!({"run":"capture-prep","account":"synthetic","mode":"test"}),
    )
}

fn provision(client: &Client) -> String {
    let setup = client.twin.call(
        "/customers",
        Options {
            method: "POST",
            body: Some(json!({"name":"Synthetic","email":"payer@example.invalid",
                "external_customer_id":PAYER,"currency":"USD","auto_collection":false,
                "auto_issuance":false,"email_delivery":false})),
            ..Default::default()
        },
    );
    assert_eq!(setup.status, 201);
    setup.body["id"].as_str().unwrap().to_owned()
}

fn payer(raw: &Value, id: &str, initial: bool) -> Result<()> {
    ensure!(!initial || raw["balance"] == "0.00", "nonzero payer");
    ensure!(
        raw["id"] == id && raw["external_customer_id"] == PAYER,
        "payer identity"
    );
    ensure!(
        raw["currency"] == "USD" && raw["timezone"] == "UTC",
        "payer settings"
    );
    for flag in [
        "auto_collection",
        "auto_issuance",
        "email_delivery",
        "automatic_tax_enabled",
    ] {
        ensure!(raw[flag] == false, "unsafe payer flag");
    }
    for field in [
        "payment_provider",
        "payment_provider_id",
        "default_payment_method",
        "payment_configuration",
        "accounting_sync_configuration",
    ] {
        ensure!(raw.get(field) == Some(&Value::Null), "connected payer");
    }
    Ok(())
}

fn preflight(ready: &Value, id: &str, mappings: &crate::Reply, history: &Value) -> Result<()> {
    // The initialized fingerprint covers provider, grace, key and flag overrides.
    // Unknown settings or a missing independent mapping read fail closed.
    ensure!(
        ready["fingerprint"] == crate::common::DEFAULT
            && &ready["fixture"] == crate::balance_observation::fixture()
            && ready.get("s3").is_none(),
        "unverified test settings"
    );
    ensure!(
        mappings.status == 200
            && mappings.body["customer_id"] == id
            && mappings.body["payment_gateway_connections"] == json!([]),
        "unverified gateways"
    );
    ensure!(
        history["data"] == json!([])
            && history["pagination_metadata"]["has_more"] == false
            && history["pagination_metadata"].get("next_cursor") == Some(&Value::Null),
        "nonempty or incomplete history"
    );
    Ok(())
}

fn run(client: &Client, id: &str, requests: &[(i64, Value)], expected: &Observation) -> Result<()> {
    let mut projection = Projection::bound(id, NAMESPACE)?;
    for (index, (offset, req)) in requests.iter().enumerate() {
        let at = strict::ANCHOR
            .parse::<orb_twin::runtime::Instant>()
            .unwrap()
            + chrono::TimeDelta::seconds(*offset);
        let at = at.to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        client.ok(json!({"op":"advance","to":at}));
        let target = req["target"].as_str().unwrap().replace("customer-1", id);
        let headers = req["headers"]
            .as_object()
            .unwrap()
            .iter()
            .map(|(name, value)| {
                assert_eq!(name, "idempotency-key");
                assert_eq!(value, "key-1");
                (name.as_str(), NAMESPACE)
            })
            .collect::<Vec<_>>();
        let reply = client.twin.call(
            &target,
            Options {
                method: req["method"].as_str().unwrap(),
                headers: &headers,
                body: req.get("body").cloned(),
                ..Default::default()
            },
        );
        let step = STEPS[index];
        let actual = projection
            .checked(step, index == 8, &reply)
            .with_context(|| format!("{SCENARIO} step {} at {at}", index + 1))?;
        if step == "customer" {
            // Check namespace and issuance in memory, outside the tape projection.
            payer(&reply.body, id, index == 0)?;
        }
        if index == 1 {
            let ready = client.call(json!({"op":"initialize","revision":"synthetic-1"}));
            let path = manifest()["requests"]["mappings"]["target"]
                .as_str()
                .unwrap()
                .replace("{customer_id}", id);
            preflight(&ready, id, &client.twin.get(&path), &actual["body"])?;
        }
        expected.compare(index, &at, &actual)?;
    }
    Ok(())
}

pub fn isolated_runs(requests: &[(i64, Value)], expected: &Observation) {
    // Same aliases, keys and run name, independent clean processes/databases.
    std::thread::scope(|scope| {
        let isolated = scope.spawn(|| {
            let client = clean();
            run(&client, &provision(&client), requests, expected).unwrap();
        });
        let client = clean();
        client.ok(json!({"op":"checkpoint","label":"clean"}));
        run(&client, &provision(&client), requests, expected).unwrap();
        client.ok(json!({"op":"restore","label":"clean"}));
        run(&client, &provision(&client), requests, expected).unwrap();
        isolated.join().unwrap();
    });
}

#[test]
fn unsafe_payer_never_reaches_balance_write() {
    let requests = requests();
    let expected = crate::balance_observation::synthetic(&requests).unwrap();
    let client = clean();
    let id = provision(&client);
    let path = format!("/customers/{id}");
    let reply = client.twin.call(
        &path,
        Options {
            method: "PUT",
            body: Some(json!({"auto_issuance":true})),
            ..Default::default()
        },
    );
    assert_eq!(reply.status, 200);
    let failure = run(&client, &id, &requests, &expected).unwrap_err();
    assert_eq!(failure.to_string(), "unsafe payer flag");
    assert_eq!(client.twin.get(&path).body["balance"], "0.00");
    assert_eq!(
        client
            .twin
            .get(&format!("{path}/balance_transactions"))
            .body["data"],
        json!([])
    );
}

#[test]
fn preflight_rejects_mismatched_unknown_or_incomplete_evidence() {
    let client = clean();
    let id = provision(&client);
    let path = format!("/customers/{id}");
    let customer = client.twin.get(&path).body;
    payer(&customer, &id, true).unwrap();
    for (field, bad) in [
        ("id", json!("canary")),
        ("external_customer_id", json!("canary")),
        ("currency", json!("EUR")),
        ("balance", json!("0.01")),
        ("auto_collection", json!(true)),
        ("auto_issuance", Value::Null),
        ("email_delivery", json!(true)),
        ("automatic_tax_enabled", json!(true)),
        ("payment_provider_id", json!("canary")),
        ("payment_provider", json!("stripe")),
    ] {
        let mut changed = customer.clone();
        changed[field] = bad;
        assert!(payer(&changed, &id, true).is_err());
        changed.as_object_mut().unwrap().remove(field);
        assert!(payer(&changed, &id, true).is_err());
    }
    let ready = client.call(json!({"op":"initialize","revision":"synthetic-1"}));
    let mut gateways = client
        .twin
        .get(&format!("{path}/payment_gateway_connections"));
    let history = client
        .twin
        .get(&format!("{path}/balance_transactions"))
        .body;
    preflight(&ready, &id, &gateways, &history).unwrap();
    for (pointer, value) in [
        ("/fixture/mode", json!("live")),
        ("/fixture/account", json!("unknown")),
        ("/fingerprint", Value::Null),
    ] {
        let mut changed = ready.clone();
        *changed.pointer_mut(pointer).unwrap() = value;
        assert!(preflight(&changed, &id, &gateways, &history).is_err());
    }
    for (pointer, value) in [
        ("/data", json!([{}])),
        ("/pagination_metadata/has_more", json!(true)),
        ("/pagination_metadata/next_cursor", json!("canary")),
        ("/pagination_metadata", Value::Null),
    ] {
        let mut changed = history.clone();
        *changed.pointer_mut(pointer).unwrap() = value;
        assert!(preflight(&ready, &id, &gateways, &changed).is_err());
    }
    gateways.status = 403;
    assert!(preflight(&ready, &id, &gateways, &history).is_err());
    gateways.status = 200;
    assert!(preflight(&ready, "different", &gateways, &history).is_err());
    gateways.body["payment_gateway_connections"] = json!([{"id":"canary"}]);
    assert!(preflight(&ready, &id, &gateways, &history).is_err());
}
