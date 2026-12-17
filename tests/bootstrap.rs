mod common;
use common::{DEFAULT, KEY, Options, Twin, Workspace, rejected, request};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, OpenOptions},
    io::Write,
    path::Path,
    process::Command,
};

#[test]
fn clean_ping_and_auth_follow_archived_schemas() {
    let twin = Twin::start();
    let api: Value =
        serde_json::from_slice(&fs::read("sources/orb-openapi.json").unwrap()).unwrap();
    let schemas = &api["components"]["schemas"];
    assert_eq!(
        api["paths"]["/ping"]["get"]["responses"]["200"]["content"]["application/json"]["schema"]["$ref"],
        "#/components/schemas/PingResponse"
    );
    let ping = twin.get("/ping");
    assert_eq!(ping.status, 200);
    assert_eq!(ping.headers["content-type"], "application/json");
    assert_eq!(
        schemas["PingResponse"]["properties"]["response"]["type"],
        "string"
    );
    assert_eq!(ping.body["response"], "pong");
    assert_eq!(twin.get("/ping?query=1").status, 200);
    assert!(!twin.startup.to_string().contains(KEY));
    let mut fixture: Value =
        serde_json::from_slice(&fs::read("fixtures/bootstrap.json").unwrap()).unwrap();
    fixture["tzdata"] = json!("2026c");
    assert_eq!(twin.startup["fixture"], fixture);
    assert_eq!(fixture["clock"], "2026-03-01T00:00:00.000Z");
    let auth = format!("Bearer {KEY}");
    for headers in [
        &[][..],
        &[("authorization", "Bearer wrong")],
        &[("authorization", KEY)],
        &[("authorization", "Basic invalid")],
        &[("authorization", &auth), ("Authorization", "Bearer wrong")],
        &[("authorization", &auth), ("authorization", &auth)],
    ] {
        let denied = twin.call(
            "/ping",
            Options {
                key: None,
                headers,
                ..Options::default()
            },
        );
        assert_eq!(denied.status, 401);
        assert_eq!(denied.headers["content-type"], "application/json");
        assert_eq!(denied.body["status"], 401);
        assert_eq!(
            denied.body["type"],
            schemas["AuthorizationError"]["properties"]["type"]["enum"][0]
        );
        assert!(!format!("{denied:?}").contains(KEY));
    }
    for path in ["/v1/ping", "/private/advance", "/probe"] {
        assert_eq!(twin.get(path).status, 404);
    }
    assert_eq!(
        twin.call(
            "/ping",
            Options {
                method: "POST",
                ..Options::default()
            }
        )
        .status,
        404
    );
}

#[test]
fn same_seed_in_two_clean_processes_reproduces_the_fingerprint() {
    let root = Workspace::clean();
    let seed = "a".repeat(64);
    let mut cmd = root.command(&["--seed", &seed]);
    let first = Twin::launch(root, &mut cmd, None);
    let fixture = &first.startup["fixture"];
    let digest = first.startup["fingerprint"].as_str().unwrap();
    assert_eq!(fixture["idSeed"], seed);
    assert_ne!(digest, DEFAULT);
    assert_eq!(
        digest,
        format!("{:x}", Sha256::digest(serde_json::to_vec(fixture).unwrap()))
    );
    assert_eq!(
        digest,
        "804ab9cc96b210da09bc460b9131c8840bc7ac5524b6533b9d7d72062c5bfc32"
    );
    let root = Workspace::clean();
    let mut cmd = root.command(&[
        "--seed",
        &seed,
        "--snapshot",
        fixture["snapshotSha256"].as_str().unwrap(),
        "--fingerprint",
        digest,
    ]);
    let second = Twin::launch(root, &mut cmd, Some(digest));
    assert_ne!(first.startup["baseUrl"], second.startup["baseUrl"]);
    assert_eq!(second.startup["fixture"], *fixture);
    let port = first.startup["baseUrl"]
        .as_str()
        .unwrap()
        .strip_suffix("/v1")
        .unwrap()
        .rsplit(':')
        .next()
        .unwrap();
    rejected(
        &mut Workspace::clean().command(&["--port", port]),
        "EADDRINUSE",
    );
}

#[test]
fn invalid_options_and_mismatched_pins_fail_before_readiness() {
    let root = Workspace::clean();
    rejected(
        &mut root.command(&["--snapshot", &"0".repeat(64)]),
        "Snapshot digest mismatch",
    );
    rejected(
        &mut root.command(&["--fingerprint", &"0".repeat(64)]),
        "Fixture fingerprint mismatch",
    );
    rejected(
        &mut root.command(&["--seed", "retry-42", "--fingerprint", DEFAULT]),
        "Fixture fingerprint mismatch",
    );
    for seed in ["", "a b", "é", &"a".repeat(65)] {
        rejected(&mut root.command(&["--seed", seed]), "Invalid seed");
    }
    for port in ["", "-1", "65536", "123456", "0x80"] {
        rejected(&mut root.command(&["--port", port]), "Invalid port");
    }
}

#[test]
fn altered_sources_and_manifests_fail_before_readiness() {
    for name in [
        "orb-openapi.json",
        "SHA256SUMS",
        "linked/api-reference.md",
        "linked.sha256",
    ] {
        let root = Workspace::clean();
        let file = root.0.path().join("sources").join(name);
        OpenOptions::new()
            .append(true)
            .open(file)
            .unwrap()
            .write_all(b" ")
            .unwrap();
        rejected(
            &mut root.command(&[]),
            &format!("Snapshot digest mismatch for {name}"),
        );
    }
}

#[test]
fn a_custom_seed_cannot_hide_fixture_drift() {
    let root = Workspace::clean();
    let file = root.0.path().join("fixtures/bootstrap.json");
    let mut fixture: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    fixture["clock"] = json!("2026-03-01T00:00:00.001Z");
    fs::write(file, fixture.to_string()).unwrap();
    rejected(
        &mut root.command(&["--seed", "retry-42"]),
        "Default fixture fingerprint mismatch",
    );
}

#[test]
fn client_rejects_nonlocal_and_ambiguous_destinations_before_transport() {
    for base in [
        "https://api.withorb.com/v1",
        "http://127.0.0.1:8000@remote.invalid/v1",
        "http://127.0.0.1:0/v1",
        "http://127.0.0.1:65536/v1",
        "http://127.0.0.1:080/v1",
        "http://192.0.2.1:8000/v1",
        "http://127.0.0.1:8000/v1/v1",
    ] {
        let err = request(base, "/ping", Options::default()).unwrap_err();
        assert_eq!(err.to_string(), "Offline destination rejected");
    }
    for path in ["//remote.invalid", "https://remote.invalid"] {
        let err = request("http://127.0.0.1:8000/v1", path, Options::default()).unwrap_err();
        assert_eq!(err.to_string(), "Offline destination rejected");
    }
}

fn clean_command(dir: &Path, program: &str) -> Command {
    let mut command = Command::new(program);
    command.current_dir(dir).env_clear();
    for var in [
        "HOME",
        "PATH",
        "CARGO_HOME",
        "RUSTUP_HOME",
        "RUSTUP_TOOLCHAIN",
        "TMPDIR",
    ] {
        if let Some(value) = std::env::var_os(var) {
            command.env(var, value);
        }
    }
    command
}

#[test]
fn launcher_discovers_sandboxed_extensions_and_rejects_collisions() {
    let root = Workspace::clean();
    let dir = root.0.path().to_owned();
    for path in [
        "Cargo.toml",
        "Cargo.lock",
        "rust-toolchain.toml",
        "build.rs",
        "orb-twin",
    ] {
        fs::copy(path, dir.join(path)).unwrap();
    }
    common::copy_tree(Path::new("src"), &dir.join("src"));
    fs::copy("tests/common/probe.rs", dir.join("src/routes/probe.rs")).unwrap();
    let build = || {
        assert!(
            clean_command(&dir, "cargo")
                .args(["build", "--frozen", "--quiet"])
                .status()
                .unwrap()
                .success()
        );
    };
    build();
    let twin = Twin::launch(root, &mut clean_command(&dir, "./orb-twin"), Some(DEFAULT));
    let denied = twin.call(
        "/probe",
        Options {
            key: None,
            ..Options::default()
        },
    );
    assert_eq!(denied.status, 401);
    assert_eq!(
        twin.get("/probe").body,
        json!({
            "tcp": "PermissionDenied", "udp": "PermissionDenied", "dns_failed": true,
            "seed": twin.startup["fixture"]["idSeed"], "version": "3.55.0"
        })
    );
    fs::copy(
        dir.join("src/routes/ping.rs"),
        dir.join("src/routes/duplicate.rs"),
    )
    .unwrap();
    build();
    rejected(
        &mut clean_command(&dir, "./orb-twin"),
        "Duplicate route GET /v1/ping",
    );
}
