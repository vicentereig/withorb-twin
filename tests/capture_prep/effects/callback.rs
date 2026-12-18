use super::*;
use receiver::Recorder;
use std::collections::BTreeSet;

// Exercise the sanitized business payload independently of the ephemeral
// endpoint secret and wire signature. Neither belongs in the delivery log.
#[test]
fn resign_projected_deliveries_and_reject_tampering() {
    use hmac::{Hmac, Mac};
    use sha2::Sha256;

    let log: Value = serde_json::from_str(include_str!("deliveries.json")).unwrap();
    assert_eq!(log["source"], "synthetic");
    let deliveries = log["deliveries"].as_array().unwrap();
    assert_eq!(deliveries.len(), 2);
    assert_eq!(deliveries[0]["message"], deliveries[1]["message"]);
    let key = "synthetic-replay-only";
    for delivery in deliveries {
        let stamp = at(delivery["offset_seconds"].as_i64().unwrap());
        let mut bytes = serde_json::to_vec(&delivery["message"]).unwrap();
        let mut mac = Hmac::<Sha256>::new_from_slice(key.as_bytes()).unwrap();
        mac.update(format!("v1:{stamp}:").as_bytes());
        mac.update(&bytes);
        let signature = format!("v1={:x}", mac.finalize().into_bytes());
        let check = |raw: &[u8], timestamp: &str| {
            orb_twin::webhooks::verify(
                key,
                timestamp,
                &signature,
                raw,
                timestamp.parse().unwrap(),
                chrono::TimeDelta::zero(),
            )
        };
        assert!(check(&bytes, &stamp));
        assert!(!check(&bytes, strict::ANCHOR));
        bytes.push(b' ');
        assert!(!check(&bytes, &stamp));
    }
}

#[test]
fn business_callback() {
    Probe::replay(
        "business-callback",
        include_str!("business-callback.json"),
        exercise,
    );
}

fn exercise(p: &mut Probe) {
    p.customer(json!({}));
    p.step("customer");
    // Private socket routing label only. Recorder bridges to literal loopback.
    let label = "https://synthetic-effects.example.invalid/hook";
    p.ids.0.insert("@receiver", label.to_owned());
    let endpoint = p.retry("register");
    let secret = endpoint["secret"].as_str().unwrap();
    assert!(!secret.is_empty());
    let receiver = Recorder::attach(&p.client, label, [500, 204]);
    p.step("endpoint");
    p.step("invalid_edit");
    for offset in (5..=30).step_by(5) {
        p.advance(offset);
        receiver.empty();
    }
    assert!(
        p.client.inspect()["attempts"]
            .as_array()
            .unwrap()
            .iter()
            .all(|a| a.get("endpoint_id").is_none())
    );
    p.step("customer");
    let edited = p.step("edit");
    let mut effects = Vec::new();
    let mut seen = BTreeSet::new();
    let mut deliveries = Vec::new();
    let mut first = None;
    for offset in [30, 35] {
        p.advance(offset);
        let wire = receiver.next();
        let event = wire.checked(secret);
        assert!(
            wire.timestamp
                .parse::<orb_twin::runtime::Instant>()
                .unwrap()
                == at(offset).parse::<orb_twin::runtime::Instant>().unwrap()
        );
        if let Some((bytes, signature)) = &first {
            assert!(&wire.raw == bytes && &wire.signature != signature);
        } else {
            p.ids.bind("@event", &event["id"]);
            first = Some((wire.raw, wire.signature));
        }
        assert!(event["customer"] == edited);
        let applied = seen.insert(event["id"].as_str().unwrap().to_owned());
        if applied {
            effects.push(event["customer"]["name"].clone());
        }
        let trace = p.client.inspect();
        let attempts: Vec<_> = trace["attempts"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|a| a.get("endpoint_id").is_some())
            .collect();
        assert_eq!(attempts.len(), deliveries.len() + 1);
        let attempt = attempts.last().unwrap();
        assert!(attempt["endpoint_id"] == endpoint["id"] && attempt["id"] == event["id"]);
        let shape = json!({"id":"@event","type":"customer.edited",
            "customer":{"id":"@customer_id","name":"Synthetic revised"},
            "properties":{"previous_attributes":{"name":"Synthetic"}}});
        assert!(
            event["properties"]["previous_attributes"]
                == shape["properties"]["previous_attributes"]
        );
        let message = p.ids.project(&shape, &event);
        strict::compare(p.area, p.index, &at(offset), &shape, &message).unwrap();
        deliveries.push(
            json!({"offset_seconds":offset,"status":attempt["status"].as_u64().unwrap(),
            "message":message,"applied":applied}),
        );
        receiver.empty();
    }
    let log: Value = serde_json::from_str(include_str!("deliveries.json")).unwrap();
    strict::compare(
        p.area,
        p.index,
        &at(35),
        &log,
        &json!({"source":"synthetic","deliveries":deliveries}),
    )
    .unwrap();
    assert!(effects == ["Synthetic revised"]);
    assert!(p.client.inspect()["pending"] == json!([]));
    p.step("customer");
    p.step("endpoint");
    p.step("unregister");
    let endpoints = p.setup("GET", "/webhook_endpoints", Value::Null, 200);
    assert!(endpoints["data"] == json!([]));
    receiver.empty();
}
