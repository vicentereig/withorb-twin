//! Assignment rows are an inventory. Only successful scenario steps are evidence.
use super::*;
use std::collections::{BTreeMap, BTreeSet};
use std::{fs, path::Path};

type Inventory = BTreeMap<String, String>;
const PLAN: &str = include_str!("../../planning/coverage.tsv");

fn error(step: usize, field: &'static str) -> Difference {
    Difference {
        scenario: "inventory",
        step,
        field,
        at: START.into(),
    }
}
fn insert(map: &mut Inventory, key: String, value: String) -> Check<()> {
    if value.is_empty() || map.insert(key, value).is_some() {
        return Err(error(map.len(), "duplicate or empty contract"));
    }
    Ok(())
}

fn inventory(plan: &str) -> Check<Inventory> {
    let mut pinned = Inventory::new();
    for (path, methods) in API["paths"].as_object().unwrap() {
        for (method, op) in methods.as_object().unwrap() {
            let id = op["operationId"]
                .as_str()
                .ok_or_else(|| error(0, "operation"))?;
            insert(
                &mut pinned,
                format!("HTTP {id}"),
                format!("{} {path}", method.to_uppercase()),
            )?;
        }
    }
    for (key, hook) in API["webhooks"].as_object().unwrap() {
        let group = hook["post"]["tags"][0]
            .as_str()
            .ok_or_else(|| error(0, "webhook"))?;
        insert(&mut pinned, format!("Webhook {key}"), group.to_string())?;
    }
    let mut spec = Inventory::new();
    for row in include_str!("../../spec/paths.tsv").lines().skip(1) {
        let f: Vec<_> = row.split('\t').collect();
        if f.len() != 9 {
            return Err(error(0, "paths"));
        }
        insert(
            &mut spec,
            format!("HTTP {}", f[3]),
            format!("{} {}", f[0], f[1]),
        )?;
    }
    for row in include_str!("../../spec/webhooks.tsv").lines().skip(1) {
        let f: Vec<_> = row.split('\t').collect();
        if f.len() != 10 || f[0] != "POST" {
            return Err(error(0, "webhooks"));
        }
        insert(&mut spec, format!("Webhook {}", f[1]), f[2].into())?;
    }
    if spec != pinned || spec.len() != 325 {
        return Err(error(0, "schema inventory"));
    }
    let guide = include_str!("../../sources/llms-full.txt")
        .split_once("## Tool reference\n")
        .unwrap()
        .1
        .split_once("## Good to know")
        .unwrap()
        .0;
    for line in guide.lines().filter(|l| l.starts_with("> `")) {
        for tool in line[2..].split(", ") {
            let name = tool.trim_matches('`');
            insert(&mut pinned, format!("MCP {name}"), name.replace('_', "-"))?;
        }
    }
    for row in include_str!("../../spec/mcp.tsv").lines().skip(1) {
        let f: Vec<_> = row.split('\t').collect();
        if f.len() != 5
            || spec.get(&format!("HTTP {}", f[1])) != Some(&format!("{} {}", f[2], f[3]))
        {
            return Err(error(0, "tool mapping"));
        }
        insert(&mut spec, format!("MCP {}", f[0]), f[1].into())?;
    }
    if spec != pinned || spec.len() != 439 {
        return Err(error(0, "tool inventory"));
    }
    for name in [
        "ObjectCreated via SQS",
        "dead-letter bucket and redelivery",
        "local/GHA equivalence",
    ] {
        insert(
            &mut pinned,
            format!("S3 S3 {name}"),
            "sources/llms-full.txt#L10541-L10691".into(),
        )?;
    }
    let mut assignments = Inventory::new();
    for (i, row) in plan.lines().skip(1).enumerate() {
        let f: Vec<_> = row.split('\t').collect();
        if f.len() != 5 || !f[3].starts_with("ORB-") || !f[4].starts_with("orb-") {
            return Err(error(i + 2, "assignment"));
        }
        insert(&mut assignments, format!("{} {}", f[0], f[1]), f[2].into())?;
    }
    if pinned != assignments {
        return Err(error(0, "coverage"));
    }
    Ok(pinned)
}

#[test]
fn assignments_match_pinned_inventories() {
    assert_eq!(inventory(PLAN).unwrap().len(), 442);
}

#[test]
fn missing_duplicate_and_remapped_coverage_fail_closed() {
    for kind in ["HTTP", "Webhook", "MCP", "S3"] {
        let row = PLAN.lines().find(|line| line.starts_with(kind)).unwrap();
        for candidate in [
            PLAN.replace(&format!("{row}\n"), ""),
            format!("{PLAN}{row}\n"),
            PLAN.replacen(row, &row.replacen('\t', "\tprivate-marker", 1), 1),
        ] {
            let failure = inventory(&candidate).unwrap_err();
            assert!(!format!("{failure:?}").contains("private-marker"));
        }
    }
}

const CLAIMS: &str = include_str!("../../release/claims.tsv");
const SCENARIOS: &[&str] = &[
    "usage",
    "T1-east",
    "T1-west",
    "T2-utc",
    "T2-pacific",
    "T3",
    "T4",
    "T5",
    "T6-open",
    "T6-issued",
    "onboarding",
    "tools",
    "accounts_portal",
    "accounts_sellers",
    "accounts_gateways",
    "accounts_usage",
    "billing_documents",
    "billing_receipt",
    "billing_reporting",
    "billing_balance_alerts",
    "billing_usage_alerts",
    "catalog_dimensions",
    "catalog_versions",
    "catalog_rating",
    "catalog_terms",
    "catalog_phases",
    "deliveries_catalog",
    "deliveries_migrations",
    "deliveries_lifecycle",
    "deliveries_trial",
    "deliveries_alerts",
    "deliveries_groups",
    "deliveries_licenses",
    "deliveries_transactions",
    "deliveries_private",
    "notifications_customers",
    "notifications_history",
    "notifications_invoices",
    "notifications_collection",
    "notifications_sync",
    "notifications_accounting",
    "notifications_delivery_only",
    "storage_parity",
    "storage_quota",
    "terms_coupons",
    "terms_migrations",
    "terms_licenses",
    "terms_costs",
    "terms_ledger",
    "tools_a_balances",
    "tools_a_rating",
    "tools_a_versions",
    "tools_a_renewal",
    "tools_a_phases",
    "tools_a_changes",
    "tools_b_catalog",
    "tools_b_events",
    "tools_b_invoices",
    "tools_b_coupons",
    "tools_b_alerts",
    "tools_b_licenses",
];

fn claims(name: &str) -> BTreeSet<String> {
    let family = name.split('-').next().unwrap();
    let mut keys = BTreeSet::new();
    for row in CLAIMS.lines().skip(1) {
        let f: Vec<_> = row.split('\t').collect();
        if f[0] == name || f[0] == family {
            // The assignment ID for each S3 responsibility contains spaces.
            if f[1] == "S3" {
                assert!(keys.insert(format!("S3 {}", f[2])));
                continue;
            }
            for id in f[2].split_whitespace() {
                assert!(keys.insert(format!("{} {id}", f[1])));
            }
        }
    }
    keys
}

#[test]
fn module_claims_match_the_release_inventory() {
    let rows = CLAIMS.lines().skip(1).collect::<BTreeSet<_>>();
    assert_eq!(rows.len(), CLAIMS.lines().count() - 1);
    assert_eq!(
        SCENARIOS.iter().collect::<BTreeSet<_>>().len(),
        SCENARIOS.len()
    );
    for file in fs::read_dir("tests/release").unwrap() {
        let path = file.unwrap().path();
        if path.extension().is_none_or(|ext| ext != "tsv") {
            continue;
        }
        let prefix = format!("{}_", path.file_stem().unwrap().to_str().unwrap());
        let registered = rows
            .iter()
            .copied()
            .filter(|row| row.starts_with(&prefix))
            .collect::<BTreeSet<_>>();
        let fragment = fs::read_to_string(path).unwrap();
        let mut lines = fragment.lines();
        assert_eq!(lines.next(), CLAIMS.lines().next());
        assert!(!registered.is_empty());
        assert_eq!(lines.clone().count(), registered.len());
        assert_eq!(registered, lines.collect());
    }
}

fn evidence(name: &'static str, steps: &[Value]) -> Check<()> {
    for (i, s) in steps.iter().enumerate() {
        let valid_claim = match &s["claim"] {
            Value::Null => true,
            Value::String(key) => key
                .split_once(' ')
                .is_some_and(|(_, id)| s["operation"] == id),
            _ => false,
        };
        if s.as_object()
            .is_none_or(|o| o.len() != 4 || !o.contains_key("claim"))
            || s["operation"].as_str().is_none_or(str::is_empty)
            || s["at"].as_str().is_none_or(|t| {
                !t.ends_with('Z') || t.parse::<orb_twin::runtime::Instant>().is_err()
            })
            || s["digest"]
                .as_str()
                .is_none_or(|d| d.len() != 64 || !d.bytes().all(|b| b.is_ascii_hexdigit()))
            || !valid_claim
        {
            return Err(Difference {
                scenario: name,
                step: i + 1,
                field: "invalid trace step",
                at: START.into(),
            });
        }
    }
    let actual = steps
        .iter()
        .filter_map(|s| s["claim"].as_str().map(String::from))
        .collect::<BTreeSet<_>>();
    if actual.is_empty() || actual != claims(name) {
        return Err(Difference {
            scenario: name,
            step: steps.len(),
            field: "scenario coverage",
            at: START.into(),
        });
    }
    // A denied write is never an interface claim. Check these independently
    // so two fresh runs that both skipped the same rejection cannot agree.
    let denied: &[&str] = match name {
        "T1-east" | "T1-west" => &["ingest", "issue-invoice"],
        "T3" => &[
            "fetch-subscription",
            "update-subscription",
            "apply-subscription-change",
            "fetch-subscription",
            "apply-subscription-change",
            "fetch-subscription",
            "apply-subscription-change",
        ],
        "T5" => &["cancel-subscription"],
        "T6-open" | "T6-issued" => &["ingest"],
        "onboarding" => &["issue-invoice", "pay-invoice"],
        _ => &[],
    };
    if !denied.is_empty() {
        let mut remaining = denied.iter();
        for (i, step) in steps.iter().enumerate() {
            let op = step["operation"].as_str().unwrap();
            if step["claim"].is_null()
                && !matches!(op, "fixture" | "advance")
                && remaining.next().copied() != Some(op)
            {
                return Err(Difference {
                    scenario: name,
                    step: i + 1,
                    field: "unexpected rejection",
                    at: step["at"].as_str().unwrap().into(),
                });
            }
        }
        if remaining.next().is_some() {
            return Err(Difference {
                scenario: name,
                step: steps.len() + 1,
                field: "missing rejection",
                at: steps.last().unwrap()["at"].as_str().unwrap().into(),
            });
        }
    }
    // A replay is required even if a future client accidentally stops sending
    // it and therefore records a shorter, internally consistent manifest.
    if name == "usage" {
        let expected = ["ping", "ingest", "ingest", "search-events"];
        for i in 0..steps.len().max(expected.len()) {
            if steps.get(i).and_then(|s| s["operation"].as_str()) != expected.get(i).copied()
                || steps[i]["claim"].is_null()
            {
                return Err(Difference {
                    scenario: name,
                    step: i + 1,
                    field: "usage sequence",
                    at: START.into(),
                });
            }
        }
    }
    // The per-run manifest protects the captured order. Also require the
    // replay and branch calls themselves if a client emits a shorter trace.
    // A denied attempt never substitutes for a successful replay.
    let repeated: &[(&str, usize)] = match name {
        "T1-east" | "T1-west" => &[("HTTP ingest", 4), ("HTTP issue-invoice", 2)],
        "T2-utc" | "T2-pacific" => &[("HTTP fetch-subscription-usage", 4)],
        "T3" => &[
            ("HTTP list-subscription-changes", 5),
            ("HTTP apply-subscription-change", 1),
        ],
        "T4" => &[("HTTP fetch-customer-credits-ledger", 2)],
        "T5" => &[
            ("HTTP cancel-subscription", 3),
            ("HTTP fetch-credit-note", 3),
        ],
        "T6-open" | "T6-issued" => &[
            ("HTTP search-events", 4),
            ("HTTP fetch-subscription-usage", 3),
        ],
        "onboarding" => &[("HTTP pay-invoice", 2)],
        "billing_documents" => &[("HTTP create-credit-note", 2)],
        "storage_parity" => &[
            ("HTTP ingest", 2),
            ("S3 S3 ObjectCreated via SQS", 2),
            ("S3 S3 dead-letter bucket and redelivery", 2),
            ("HTTP fetch-subscription-usage", 3),
            ("HTTP fetch-subscription-costs", 3),
            ("HTTP list-invoices", 3),
        ],
        "storage_quota" => &[("S3 S3 ObjectCreated via SQS", 2)],
        _ => &[],
    };
    for &(key, count) in repeated {
        if steps.iter().filter(|s| s["claim"] == key).count() != count {
            return Err(Difference {
                scenario: name,
                step: steps.len(),
                field: "repeated claim count",
                at: START.into(),
            });
        }
    }
    Ok(())
}

#[test]
fn denied_or_missing_replay_cannot_satisfy_repeated_claims() {
    let name = "billing_documents";
    let mut steps = claims(name)
        .into_iter()
        .map(|key| {
            let (kind, op) = key.split_once(' ').unwrap();
            step(op, START, &Value::Null, Some(kind))
        })
        .collect::<Vec<_>>();
    for denied in [false, true] {
        if denied {
            steps.push(step("create-credit-note", START, &json!(400), None));
        }
        assert_eq!(
            evidence(name, &steps).unwrap_err().field,
            "repeated claim count"
        );
    }
}

#[test]
fn successful_coverage_cannot_replace_the_failed_compensation() {
    let name = "T5";
    let mut steps = claims(name)
        .into_iter()
        .map(|key| {
            let (kind, op) = key.split_once(' ').unwrap();
            step(op, START, &Value::Null, Some(kind))
        })
        .collect::<Vec<_>>();
    for op in ["cancel-subscription", "fetch-credit-note"] {
        steps.extend(vec![step(op, START, &Value::Null, Some("HTTP")); 2]);
    }
    assert_eq!(
        evidence(name, &steps).unwrap_err().field,
        "missing rejection"
    );
    steps.push(step("cancel-subscription", START, &json!(500), None));
    evidence(name, &steps).unwrap();
    steps.push(step("cancel-subscription", START, &json!(500), None));
    assert_eq!(
        evidence(name, &steps).unwrap_err().field,
        "unexpected rejection"
    );
}

const PRODUCERS: &str = include_str!("../../src/alerts/producers.tsv");

// Keep delivery evidence distinct from a business trigger even if a scenario
// is renamed or one of the producer assignments changes.
fn delivery_only(table: &str, all: &Inventory) -> Check<BTreeSet<String>> {
    let mut schemas = BTreeSet::new();
    let mut limited = BTreeSet::new();
    for (i, row) in table.lines().skip(1).enumerate() {
        let invalid = || error(i + 2, "webhook producer inventory");
        let columns = row.split('\t').collect::<Vec<_>>();
        let [wire, count, status, _] = columns.as_slice() else {
            return Err(invalid());
        };
        let private = match *status {
            "unsupported" | "private" => true,
            "wired" | "adapter" => false,
            _ => return Err(invalid()),
        };
        let variants: &[&str] = match *count {
            "1" => &[""],
            "2" => &["", ".standard"],
            _ => return Err(invalid()),
        };
        for suffix in variants {
            let key = format!("Webhook {wire}{suffix}");
            if !all.contains_key(&key) || !schemas.insert(key.clone()) {
                return Err(invalid());
            }
            if private {
                limited.insert(key);
            }
        }
    }
    if schemas.len() != all.keys().filter(|k| k.starts_with("Webhook ")).count() {
        return Err(error(0, "missing webhook producer"));
    }
    Ok(limited)
}

fn check_scope(key: &str, scenarios: &[&str], limited: &BTreeSet<String>) -> Check<()> {
    if key.starts_with("Webhook ")
        && scenarios.iter().any(|name| {
            matches!(*name, "notifications_delivery_only" | "deliveries_private")
                != limited.contains(key)
        })
    {
        return Err(error(0, "webhook producer scope"));
    }
    Ok(())
}

#[test]
fn private_delivery_cannot_substitute_for_a_business_trigger() {
    let all = inventory(PLAN).unwrap();
    let limited = delivery_only(PRODUCERS, &all).unwrap();
    for (key, scenario) in [
        ("Webhook invoice.issued", "deliveries_private"),
        (
            "Webhook invoice.undo_mark_as_paid.standard",
            "notifications_invoices",
        ),
        ("Webhook resource_event.test", "notifications_history"),
    ] {
        assert_eq!(
            check_scope(key, &[scenario], &limited).unwrap_err().field,
            "webhook producer scope"
        );
    }
    let bad = PRODUCERS.replacen("unsupported", "private-marker", 1);
    let err = delivery_only(&bad, &all).unwrap_err();
    assert!(!format!("{err:?}").contains("private-marker"));
}

#[test]
fn report_unverified_interfaces() {
    let all = inventory(PLAN).unwrap();
    let limited = delivery_only(PRODUCERS, &all).unwrap();
    let mut verified = BTreeMap::<String, Vec<&str>>::new();
    let report = std::env::var_os("ORB_RELEASE_REPORT").map(std::path::PathBuf::from);
    let baseline = std::env::var_os("ORB_RELEASE_BASELINE").map(std::path::PathBuf::from);
    let full = std::env::var_os("ORB_RELEASE_REQUIRE_FULL").is_some();
    let cross = full || std::env::var_os("ORB_RELEASE_REQUIRE_CROSS").is_some();
    let label = if let Some(dir) = &report {
        verify_reports(dir, baseline.as_deref(), cross).unwrap();
        "synthetic"
    } else {
        assert!(!cross, "missing cross-platform evidence");
        "claimed"
    };
    for row in CLAIMS.lines().skip(1) {
        let f: Vec<_> = row.split('\t').collect();
        assert_eq!(f.len(), 3);
        assert!(
            SCENARIOS
                .iter()
                .any(|s| *s == f[0] || s.split('-').next() == Some(f[0]))
        );
        assert!(!f[2].is_empty());
    }
    for &scenario in SCENARIOS {
        let keys = claims(scenario);
        assert!(!keys.is_empty());
        for key in keys {
            assert!(all.contains_key(&key), "unpinned claim");
            verified.entry(key).or_default().push(scenario);
        }
    }
    for key in all.keys() {
        match verified.get(key) {
            Some(scenarios) => {
                check_scope(key, scenarios, &limited).unwrap();
                println!("{label}\t{key}\t{}", scenarios.join(","));
                if limited.contains(key) {
                    eprintln!("delivery-only\t{key}");
                }
                if key == "S3 S3 local/GHA equivalence" {
                    eprintln!("separate packaging checks required\t{key}");
                }
            }
            None => println!("unverified\t{key}"),
        }
    }
    if full && verified.len() != all.len() {
        panic!("{:?}", error(0, "unverified interfaces"));
    }
}

#[test]
fn missing_scenario_evidence_is_redacted() {
    let incomplete = [
        step("ping", START, &json!("private-marker"), Some("HTTP")),
        step("ingest", START, &json!([]), Some("HTTP")),
    ];
    let failure = evidence("usage", &incomplete).unwrap_err();
    assert_eq!(failure.field, "scenario coverage");
    let mut invalid = incomplete;
    invalid[1]["claim"] = json!("HTTP search-events");
    assert_eq!(
        evidence("usage", &invalid).unwrap_err().field,
        "invalid trace step"
    );
    assert!(!format!("{failure:?}").contains("private-marker"));
}

pub(super) fn compare(name: &'static str, expected: &[Value], actual: &[Value]) -> Check<()> {
    for i in 0..expected.len().max(actual.len()) {
        if expected.get(i) != actual.get(i) {
            let field = ["operation", "at", "digest", "claim"]
                .into_iter()
                .find(|key| {
                    expected.get(i).and_then(|v| v.get(*key))
                        != actual.get(i).and_then(|v| v.get(*key))
                })
                .unwrap_or("trace");
            return Err(Difference {
                scenario: name,
                step: i + 1,
                field,
                at: actual
                    .get(i)
                    .and_then(|v| v["at"].as_str())
                    .unwrap_or(START)
                    .into(),
            });
        }
    }
    Ok(())
}

// The repository may be uncommitted. Identify the actual source tree, including
// the harness, and its offline inputs independently of Git or a CI job label.
fn fingerprint(roots: &[&str]) -> String {
    fn visit(path: &Path, hash: &mut Sha256) {
        let kind = fs::symlink_metadata(path).unwrap().file_type();
        if kind.is_dir() {
            let mut entries: Vec<_> = fs::read_dir(path)
                .unwrap()
                .map(|entry| entry.unwrap().path())
                .collect();
            entries.sort();
            for entry in entries {
                visit(&entry, hash);
            }
        } else {
            assert!(kind.is_file(), "invalid release input");
            hash.update(path.as_os_str().as_encoded_bytes());
            hash.update([0]);
            hash.update(Sha256::digest(fs::read(path).unwrap()));
        }
    }
    let mut hash = Sha256::new();
    for root in roots {
        visit(Path::new(root), &mut hash);
    }
    format!("{:x}", hash.finalize())
}

static REVISION: LazyLock<String> = LazyLock::new(|| {
    fingerprint(&[
        "Cargo.toml",
        "build.rs",
        "src",
        "tests/common",
        "tests/webhooks/receiver.rs",
        "tests/mcp/server.rs",
        "tests/release.rs",
        "tests/release",
        "tests/vcr",
    ])
});
static INPUTS: LazyLock<String> = LazyLock::new(|| {
    fingerprint(&[
        "Cargo.lock",
        "rust-toolchain.toml",
        "fixtures",
        "sources",
        "spec",
        "planning/coverage.tsv",
        "release/claims.tsv",
    ])
});

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Run {
    id: String,
    os: String,
    arch: String,
    revision: String,
    inputs: String,
}

impl Run {
    fn new() -> Self {
        let mut bytes = [0; 32];
        getrandom::fill(&mut bytes).expect("run identifier");
        Self {
            id: format!("{:x}", Sha256::digest(bytes)),
            os: std::env::consts::OS.into(),
            arch: std::env::consts::ARCH.into(),
            revision: REVISION.clone(),
            inputs: INPUTS.clone(),
        }
    }

    fn trace(&self, name: &str, steps: &[Value]) -> Value {
        json!({"source":"synthetic","fixture":common::DEFAULT,"scenario":name,
               "os":self.os,"arch":self.arch,"run":self.id,"revision":self.revision,
               "inputs":self.inputs,"steps":steps})
    }

    fn step_hashes(&self, name: &str, steps: &[Value]) -> Vec<String> {
        steps
            .iter()
            .enumerate()
            .map(|(i, step)| {
                let bound = serde_json::to_vec(&(self, name, i, step)).unwrap();
                format!("{:x}", Sha256::digest(bound))
            })
            .collect()
    }

    fn independent(&self, other: &Self, cross: bool) -> Check<()> {
        if self.id == other.id {
            return Err(error(0, "reused run"));
        }
        if cross
            && !matches!(
                (self.os.as_str(), other.os.as_str()),
                ("macos", "linux") | ("linux", "macos")
            )
        {
            return Err(error(0, "expected independent macOS and Linux runs"));
        }
        Ok(())
    }
}

// One index per test process. Each array commits to every step in order,
// including denied calls, replays and repeated operations with the same claim.
#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    run: Run,
    traces: BTreeMap<String, Vec<String>>,
}

fn write_new(path: &Path, data: &impl serde::Serialize) -> Check<()> {
    let file = fs::File::create_new(path).map_err(|_| error(0, "new trace"))?;
    serde_json::to_writer(file, data).map_err(|_| error(0, "write trace"))
}

impl Manifest {
    fn open(dir: &Path) -> Check<Self> {
        let file = fs::File::open(dir.join("manifest.json"))
            .map_err(|_| error(0, "missing run manifest"))?;
        let saved: Self =
            serde_json::from_reader(file).map_err(|_| error(0, "run manifest format"))?;
        let run = &saved.run;
        if run.id.len() != 64
            || !run.id.bytes().all(|b| b.is_ascii_hexdigit())
            || !matches!(run.os.as_str(), "macos" | "linux")
            || run.arch.is_empty()
            || run.revision != *REVISION
            || run.inputs != *INPUTS
            || saved.traces.len() != SCENARIOS.len()
            || !SCENARIOS.iter().all(|s| saved.traces.contains_key(*s))
        {
            return Err(error(0, "run provenance"));
        }
        Ok(saved)
    }

    fn load(&self, dir: &Path, name: &'static str) -> Check<Vec<Value>> {
        let fail = |step, field| Difference {
            scenario: name,
            step,
            field,
            at: START.into(),
        };
        let file = fs::File::open(dir.join(format!("{name}.json")))
            .map_err(|_| fail(0, "missing trace"))?;
        let saved: Value = serde_json::from_reader(file).map_err(|_| fail(0, "trace format"))?;
        let steps = saved["steps"]
            .as_array()
            .ok_or_else(|| fail(0, "missing evidence"))?;
        if saved != self.run.trace(name, steps) {
            return Err(fail(0, "trace provenance"));
        }
        evidence(name, steps)?;
        let expected = self
            .traces
            .get(name)
            .ok_or_else(|| fail(0, "missing scenario"))?;
        let actual = self.run.step_hashes(name, steps);
        for i in 0..expected.len().max(actual.len()) {
            if actual.get(i) != expected.get(i) {
                return Err(fail(i + 1, "ordered step digest"));
            }
        }
        Ok(steps.clone())
    }

    fn record(&mut self, dir: &Path, name: &'static str, steps: &[Value]) -> Check<()> {
        if !SCENARIOS.contains(&name) || self.traces.contains_key(name) {
            return Err(error(0, "unexpected or repeated scenario"));
        }
        write_new(
            &dir.join(format!("{name}.json")),
            &self.run.trace(name, steps),
        )?;
        self.traces
            .insert(name.into(), self.run.step_hashes(name, steps));
        if self.traces.len() == SCENARIOS.len() {
            write_new(&dir.join("manifest.json"), self)?;
        }
        Ok(())
    }
}

fn verify_reports(dir: &Path, baseline: Option<&Path>, cross: bool) -> Check<()> {
    let report = Manifest::open(dir)?;
    let previous = if let Some(other) = baseline {
        let canonical = |path: &Path| {
            path.canonicalize()
                .map_err(|_| error(0, "missing run directory"))
        };
        if canonical(dir)? == canonical(other)? {
            return Err(error(0, "reused directory"));
        }
        let manifest = Manifest::open(other)?;
        report.run.independent(&manifest.run, cross)?;
        Some((other, manifest))
    } else if cross {
        return Err(error(0, "missing cross-platform evidence"));
    } else {
        None
    };
    for &name in SCENARIOS {
        let steps = report.load(dir, name)?;
        if let Some((other, manifest)) = &previous {
            compare(name, &manifest.load(other, name)?, &steps)?;
        }
    }
    Ok(())
}

pub(super) fn finish(name: &'static str, steps: &[Value]) -> Check<()> {
    evidence(name, steps)?;
    if let Some(dir) = std::env::var_os("ORB_RELEASE_OUTPUT") {
        static OUTPUT: LazyLock<std::sync::Mutex<Manifest>> = LazyLock::new(|| {
            std::sync::Mutex::new(Manifest {
                run: Run::new(),
                traces: BTreeMap::new(),
            })
        });
        OUTPUT
            .lock()
            .unwrap()
            .record(Path::new(&dir), name, steps)?;
    }
    if let Some(dir) = std::env::var_os("ORB_RELEASE_BASELINE") {
        let dir = Path::new(&dir);
        compare(name, &Manifest::open(dir)?.load(dir, name)?, steps)?;
    }
    Ok(())
}

#[test]
fn first_difference_excludes_the_payload_and_untrusted_baseline() {
    let local = vec![
        step("ping", START, &json!("pong"), Some("HTTP")),
        step("ingest", START, &json!([]), Some("HTTP")),
    ];
    let mut changed = local.clone();
    changed[1]["digest"] = json!("private-marker");
    let diff = compare("usage", &changed, &local).unwrap_err();
    assert_eq!(
        (diff.step, diff.field, diff.at.as_str()),
        (2, "digest", START)
    );
    assert!(!format!("{diff:?}").contains("private-marker"));
    assert_eq!(compare("usage", &local, &local[..1]).unwrap_err().step, 2);
}

#[test]
fn standalone_report_rejects_lost_replay_reordering_and_truncation() {
    let output = tempfile::tempdir().unwrap();
    let dir = output.path();
    let mut manifest = Manifest {
        run: Run::new(),
        traces: BTreeMap::new(),
    };
    let steps: Vec<_> = ["ping", "ingest", "ingest", "search-events"]
        .into_iter()
        .enumerate()
        .map(|(i, op)| step(op, START, &json!(i), Some("HTTP")))
        .collect();
    manifest.record(dir, "usage", &steps).unwrap();
    assert!(!dir.join("manifest.json").exists());
    assert!(manifest.record(dir, "usage", &steps).is_err());
    assert_eq!(manifest.load(dir, "usage").unwrap(), steps);
    let check = |changed: Value, index, field| {
        fs::write(
            dir.join("usage.json"),
            serde_json::to_vec(&changed).unwrap(),
        )
        .unwrap();
        let err = manifest.load(dir, "usage").unwrap_err();
        assert_eq!((err.step, err.field), (index, field));
        assert!(!format!("{err:?}").contains("private-marker"));
    };
    let mut changed = steps.clone();
    changed.remove(2);
    check(manifest.run.trace("usage", &changed), 3, "usage sequence");
    let mut denied = steps.clone();
    denied[2]["claim"] = Value::Null;
    check(manifest.run.trace("usage", &denied), 3, "usage sequence");
    check(
        manifest.run.trace("usage", &steps[..3]),
        3,
        "scenario coverage",
    );
    let mut swapped = steps.clone();
    swapped.swap(1, 2);
    check(
        manifest.run.trace("usage", &swapped),
        2,
        "ordered step digest",
    );
    let mut duplicated = steps.clone();
    duplicated[2] = steps[1].clone();
    check(
        manifest.run.trace("usage", &duplicated),
        3,
        "ordered step digest",
    );
    for key in [
        "scenario", "run", "os", "arch", "revision", "inputs", "fixture", "source",
    ] {
        let mut mixed = manifest.run.trace("usage", &steps);
        mixed[key] = json!("private-marker");
        check(mixed, 0, "trace provenance");
    }
}

#[test]
fn cross_platform_gate_rejects_self_copies_and_mismatched_inputs() {
    let a = tempfile::tempdir().unwrap();
    let b = tempfile::tempdir().unwrap();
    let (a, b) = (a.path(), b.path());
    let mut manifest = Manifest {
        run: Run::new(),
        traces: SCENARIOS
            .iter()
            .map(|s| (s.to_string(), vec!["0".repeat(64)]))
            .collect(),
    };
    manifest.run.os = "linux".into();
    write_new(&a.join("manifest.json"), &manifest).unwrap();
    assert_eq!(
        verify_reports(a, None, true).unwrap_err().field,
        "missing cross-platform evidence"
    );
    assert_eq!(
        verify_reports(a, Some(a), true).unwrap_err().field,
        "reused directory"
    );
    let check = |candidate: &Manifest, field| {
        fs::write(
            b.join("manifest.json"),
            serde_json::to_vec(candidate).unwrap(),
        )
        .unwrap();
        let err = verify_reports(a, Some(b), true).unwrap_err();
        assert_eq!(err.field, field);
        assert!(!format!("{err:?}").contains("private-marker"));
    };
    check(&manifest, "reused run");
    manifest.run.os = "macos".into();
    check(&manifest, "reused run");
    manifest.run.id = Run::new().id;
    check(&manifest, "missing trace");
    manifest.run.os = "linux".into();
    check(&manifest, "expected independent macOS and Linux runs");
    manifest.run.inputs = "private-marker".into();
    check(&manifest, "run provenance");
    manifest.run.inputs = INPUTS.clone();
    manifest.run.revision = "private-marker".into();
    check(&manifest, "run provenance");
    manifest.run.revision = REVISION.clone();
    manifest.traces.remove("usage");
    check(&manifest, "run provenance");
}
