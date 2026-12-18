//! Separate in-memory observation contract for the synthetic balance fixture.
//! No recorder or hosted provenance is supported. Never rewrite metadata to
//! pass strict playback. The original tape and manifest stay byte-for-byte pinned.
use crate::{
    Reply, SCENARIO, STEPS, cassette, manifest, requests,
    sanitize::{self, Projection},
    strict,
};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::sync::LazyLock;

fn sha256(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

static PROVENANCE: LazyLock<Value> = LazyLock::new(|| {
    // load verifies the snapshot and linked-source manifests and all their files.
    let startup = orb_twin::fixture::load(Default::default()).unwrap();
    let plan = manifest();
    let manifest_sha = sha256(include_bytes!("manifest.json"));
    let tape_sha = sha256(include_bytes!("balance.json"));
    assert_eq!(
        manifest_sha,
        "821fc3419aa176f8c95e682b080ec6ed350361dd641c795ddc490c296ea46ff8"
    );
    assert_eq!(
        tape_sha,
        "942e276e18f798a734169f81e7edd5ce9d67ab3a089c2c84752a4acb95d4a1ef"
    );
    json!({
        "format":"balance-observation-v1","scenario":SCENARIO,"owner":"ORB-47",
        "source":plan["source"],"mode":plan["mode"],"account":plan["account"],
        "snapshot":plan["snapshot"],"settings":plan["settings"],"api":plan["api"],
        "openapi_version":plan["openapi_version"],"sdk":plan["sdk"],"client":plan["client"],
        "client_version":env!("CARGO_PKG_VERSION"),"retries":0,"initial":"empty",
        "fixture":startup,"manifest_sha256":manifest_sha,"cassette_sha256":tape_sha,
        "payer":"customer-1","namespace":"namespace-1","gateway_mappings":[],
        "provider_overrides":false,"quota":"synthetic-unthrottled",
        "anchor":strict::ANCHOR,"created_at_bounds_seconds":[4,4]
    })
});

pub fn fixture() -> &'static Value {
    &PROVENANCE["fixture"]["fixture"]
}

fn specimen() -> Value {
    // Hand-authored interactions only. No raw loopback traffic is serialized.
    json!({"provenance":*PROVENANCE,"steps":cassette()["interactions"]})
}

pub struct Observation {
    digest: String,
    replies: Vec<Value>,
}

pub fn synthetic(requests: &[(i64, Value)]) -> Result<Observation> {
    // Independently pinned SHA-256 of compact, sorted-key synthetic JSON.
    validate(
        &specimen(),
        requests,
        "336397fea238571d17164c9490159ce5b94ec843c1e6b9f0378511d7353d11c0",
    )
}

fn validate(value: &Value, requests: &[(i64, Value)], digest: &str) -> Result<Observation> {
    let encoded = value.to_string();
    sanitize::scan(&encoded)?;
    ensure!(sha256(encoded.as_bytes()) == digest, "observation digest");
    ensure!(
        value.as_object().is_some_and(|o| o.len() == 2) && value["provenance"] == *PROVENANCE,
        "unverified observation provenance"
    );
    let rows = value["steps"].as_array().context("missing steps")?;
    ensure!(
        rows.len() == STEPS.len() && requests.len() == STEPS.len(),
        "step count"
    );
    let anchor = strict::ANCHOR
        .parse::<orb_twin::runtime::Instant>()
        .unwrap();
    let bounds = &PROVENANCE["created_at_bounds_seconds"];
    let bound = |i: usize| anchor + chrono::TimeDelta::seconds(bounds[i].as_i64().unwrap());
    let window = bound(0)..=bound(1);
    let mut projection = Projection::bound("customer-1", "key-1")?;
    let mut replies = Vec::new();
    for (index, (row, (offset, request))) in rows.iter().zip(requests).enumerate() {
        ensure!(
            row.as_object().is_some_and(|o| o.len() == 3)
                && row["offset_seconds"] == *offset
                && row["request"] == *request,
            "request mismatch"
        );
        let saved = &row["reply"];
        let mut reply = Reply {
            status: saved["status"]
                .as_u64()
                .and_then(|n| n.try_into().ok())
                .context("status")?,
            body: saved["body"].clone(),
            headers: Default::default(),
        };
        for (name, value) in saved["headers"].as_object().context("markers")? {
            let name = hyper::header::HeaderName::from_bytes(name.as_bytes())
                .ok()
                .context("marker name")?;
            let value = value
                .as_str()
                .and_then(|s| s.parse().ok())
                .context("marker value")?;
            reply.headers.append(name, value);
        }
        // Already sanitized inputs must be fixed points of the allowlist.
        let safe = projection.checked(STEPS[index], index == 8, &reply)?;
        ensure!(&safe == saved, "noncanonical projection");
        // Both limits coincide for this frozen synthetic clock. Do not silently
        // normalize away offsets, or move creation to the time of a later read.
        let body = &safe["body"];
        if STEPS[index] == "history" {
            let page = &body["pagination_metadata"];
            ensure!(
                body["data"]
                    .as_array()
                    .is_some_and(|rows| rows.len() == usize::from(index > 1))
                    && page["has_more"] == false
                    && page.get("next_cursor") == Some(&Value::Null),
                "incomplete or duplicated history"
            );
        }
        for tx in body["data"]
            .as_array()
            .into_iter()
            .flatten()
            .chain((STEPS[index] == "increment").then_some(body))
        {
            let created = tx["created_at"].as_str().context("missing timestamp")?;
            ensure!(
                created.ends_with('Z')
                    && created
                        .parse::<orb_twin::runtime::Instant>()
                        .is_ok_and(|at| window.contains(&at)),
                "outside creation bounds"
            );
        }
        replies.push(safe);
    }
    Ok(Observation {
        digest: digest.into(),
        replies,
    })
}

impl Observation {
    pub fn compare(&self, index: usize, at: &str, actual: &Value) -> Result<()> {
        let expected = &self.replies[index];
        if let Err(diff) = strict::compare(SCENARIO, index + 1, at, expected, actual) {
            // Only reviewed values for the synthetic financial control can be
            // published. Never extract a value via an untrusted diagnostic path.
            let reviewed = |value: &Value| {
                let v = &value["body"]["data"][0]["ending_balance"];
                if diff.field == "state.body.data[0].ending_balance"
                    && matches!(v.as_str(), Some("3.00" | "7.00"))
                {
                    v.clone()
                } else {
                    json!("[withheld]")
                }
            };
            let report = json!({
                "source":"synthetic","difference":diff,"owner":"ORB-47",
                "expected":reviewed(expected),"actual":reviewed(actual),
                "classification":"awaiting evidence","sha256":self.digest,
                "fix":null,"retest":"tests/capture_prep.rs#balance_readback_conflict_and_replay"
            });
            sanitize::scan(&report.to_string())?;
            anyhow::bail!("{report}");
        }
        Ok(())
    }
}

#[test]
fn rejects_unreviewed_provenance_steps_and_secrets_even_with_new_digest() {
    let requests = requests();
    let original = specimen();
    let digest = sha256(original.to_string().as_bytes());
    for pointer in [
        "/provenance/source",
        "/provenance/mode",
        "/provenance/account",
        "/provenance/settings/exports",
        "/provenance/client_version",
        "/provenance/api",
        "/provenance/fixture/fixture/idSeed",
        "/provenance/fixture/fixture/snapshotSha256",
        "/provenance/anchor",
        "/provenance/created_at_bounds_seconds",
        "/provenance/cassette_sha256",
        "/steps/2/request/body/amount",
        "/steps/2/offset_seconds",
        "/steps/9/reply/body/id",
        "/steps/10/reply/body/data/0/id",
    ] {
        let mut value = original.clone();
        *value.pointer_mut(pointer).unwrap() = json!("untrusted");
        assert!(validate(&value, &requests, &sha256(value.to_string().as_bytes())).is_err());
    }
    let mut value = original.clone();
    value["steps"][10]["reply"]["body"]["data"][0]["ending_balance"] = json!("7.00");
    assert!(validate(&value, &requests, &digest).is_err());
    for (field, changed) in [
        ("data", json!([])),
        (
            "data",
            json!([
                original["steps"][2]["reply"]["body"],
                original["steps"][2]["reply"]["body"]
            ]),
        ),
        (
            "pagination_metadata",
            json!({"has_more":true,"next_cursor":"cursor-1"}),
        ),
    ] {
        let mut value = original.clone();
        value["steps"][10]["reply"]["body"][field] = changed;
        assert!(validate(&value, &requests, &sha256(value.to_string().as_bytes())).is_err());
    }
    for (field, input) in [
        ("created_at", "2026-03-01T00:00:20Z"),
        ("metadata", "unreviewed"),
        ("email", "CANARY"),
    ] {
        let mut value = original.clone();
        value["steps"][10]["reply"]["body"]["data"][0][field] = json!(input);
        let err = validate(&value, &requests, &sha256(value.to_string().as_bytes()))
            .err()
            .unwrap();
        sanitize::scan(&format!("{err:?}")).unwrap();
    }
}

#[test]
fn synthetic_negative_control_reports_reviewed_values_for_same_digest() {
    let observation = synthetic(&requests()).unwrap();
    let mut actual = observation.replies[10].clone();
    let at = "2026-03-01T00:00:20.000Z";
    for (input, published) in [("7.00", "7.00"), ("canary@example.invalid", "[withheld]")] {
        actual["body"]["data"][0]["ending_balance"] = json!(input);
        let err = observation.compare(10, at, &actual).unwrap_err();
        sanitize::scan(&format!("{err:?}")).unwrap();
        let report: Value = serde_json::from_str(&err.to_string()).unwrap();
        assert_eq!(
            report["difference"],
            json!({"scenario":SCENARIO,"step":11,"at":at,
            "field":"state.body.data[0].ending_balance"})
        );
        assert_eq!(report["expected"], "3.00");
        assert_eq!(report["actual"], published);
        assert_eq!(report["owner"], "ORB-47");
        assert_eq!(report["classification"], "awaiting evidence");
        assert_eq!(report["fix"], Value::Null);
        assert_eq!(
            report["retest"],
            "tests/capture_prep.rs#balance_readback_conflict_and_replay"
        );
        assert_eq!(report["sha256"], observation.digest);
    }
    observation
        .compare(10, at, &observation.replies[10])
        .unwrap();
}
