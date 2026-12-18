use anyhow::{Context, Result, bail, ensure};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, fs, path::Path};

pub const DEFAULT_FINGERPRINT: &str =
    "8ac7d6874b8dcb681b62ee225aaed5cf4112d06fbfc81eb404c765bf66b4ca92";
pub const SQLITE_VERSION: &str = "3.55.0";

#[derive(Default)]
pub struct Options {
    pub port: u16,
    pub control: Option<std::path::PathBuf>,
    pub database: Option<std::path::PathBuf>,
    pub telemetry: Option<std::path::PathBuf>,
    seed: Option<String>,
    snapshot: Option<String>,
    fingerprint: Option<String>,
}

impl Options {
    pub fn parse() -> Result<Self> {
        let mut opts = Self::default();
        let mut args = std::env::args().skip(1);
        while let Some(arg) = args.next() {
            let (flag, value) = match arg.split_once('=') {
                Some((flag, value)) => (flag, value.to_owned()),
                None => (arg.as_str(), args.next().context("Missing option value")?),
            };
            match flag {
                "--port" => {
                    ensure!(
                        value.len() <= 5 && value.bytes().all(|b| b.is_ascii_digit()),
                        "Invalid port"
                    );
                    opts.port = value.parse().context("Invalid port")?;
                }
                "--control" => opts.control = Some(value.into()),
                "--database" => opts.database = Some(value.into()),
                "--telemetry" => opts.telemetry = Some(value.into()),
                "--seed" => opts.seed = Some(value),
                "--snapshot" => opts.snapshot = Some(value),
                "--fingerprint" => opts.fingerprint = Some(value),
                _ => bail!("Unknown option"),
            }
        }
        Ok(opts)
    }
}

// Sorted keys keep the digest stable across languages and serde feature flags.
pub type Fixture = BTreeMap<String, String>;

#[derive(Serialize)]
pub struct Startup {
    pub fixture: Fixture,
    fingerprint: String,
    version: &'static str,
}

pub(crate) fn sha256(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn verify_manifest(file: &str, digest: &str) -> Result<()> {
    let root = Path::new("sources");
    let manifest = fs::read(root.join(file)).with_context(|| format!("Cannot read {file}"))?;
    ensure!(
        sha256(&manifest) == digest,
        "Snapshot digest mismatch for {file}"
    );
    for line in std::str::from_utf8(&manifest)?.lines() {
        let (expected, path) = line.split_once("  ").context("Invalid manifest entry")?;
        let bytes = fs::read(root.join(path)).with_context(|| format!("Cannot read {path}"))?;
        ensure!(
            sha256(&bytes) == expected,
            "Snapshot digest mismatch for {path}"
        );
    }
    Ok(())
}

pub fn load(opts: Options) -> Result<Startup> {
    ensure!(
        rusqlite::version() == SQLITE_VERSION,
        "Expected SQLite {SQLITE_VERSION}"
    );
    let mut fixture: Fixture = serde_json::from_slice(&fs::read("fixtures/bootstrap.json")?)?;
    let tzdata = jiff_tzdb::VERSION.context("Missing timezone database version")?;
    ensure!(
        fixture.insert("tzdata".into(), tzdata.into()).is_none(),
        "Unexpected tzdata override"
    );
    ensure!(
        sha256(&serde_json::to_vec(&fixture)?) == DEFAULT_FINGERPRINT,
        "Default fixture fingerprint mismatch"
    );
    ensure!(
        jiff_tzdb::get(&fixture["timezone"]).is_some(),
        "Unknown timezone"
    );

    let snapshot = &fixture["snapshotSha256"];
    if let Some(expected) = opts.snapshot {
        ensure!(&expected == snapshot, "Snapshot digest mismatch");
    }
    if let Some(seed) = opts.seed {
        ensure!(
            (1..=64).contains(&seed.len())
                && seed
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b)),
            "Invalid seed"
        );
        fixture.insert("idSeed".into(), seed);
    }
    verify_manifest("SHA256SUMS", &fixture["snapshotSha256"])?;
    verify_manifest("linked.sha256", &fixture["linkedSha256"])?;
    let fingerprint = sha256(&serde_json::to_vec(&fixture)?);
    if let Some(expected) = opts.fingerprint {
        ensure!(expected == fingerprint, "Fixture fingerprint mismatch");
    }
    Ok(Startup {
        fixture,
        fingerprint,
        version: env!("CARGO_PKG_VERSION"),
    })
}
