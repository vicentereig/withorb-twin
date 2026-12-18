# Offline release checks

The [release integration suite](../tests/release.rs) drives the compiled service on literal loopback with synthetic credentials and temporary SQLite databases. All claims refer to the local twin. There are no hosted observations, external accounts or capture switches.

## Reproduce the evidence

Start in the repository root with the pinned compiler and a populated Cargo cache as described in [DEVELOPMENT.md](../DEVELOPMENT.md). On macOS, the service must be able to install its own offline policy.

```sh
set -eu
native=$(mktemp -d)
repeat=$(mktemp -d)
export CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_NET_OFFLINE=true
ORB_RELEASE_OUTPUT="$native" cargo test --frozen -j 1 --test release -- --test-threads=1
ORB_RELEASE_OUTPUT="$repeat" ORB_RELEASE_BASELINE="$native" cargo test --frozen -j 1 --test release -- --test-threads=1
ORB_RELEASE_REPORT="$repeat" ORB_RELEASE_BASELINE="$native" cargo test --frozen -j 1 --test release audit::report_unverified_interfaces -- --exact --nocapture
```

Use fresh output directories outside the source tree. Run the entire suite in one test process with the source and input files held fixed. Each process generates a random run ID. It creates one JSON file per scenario and writes `manifest.json` only after every registered scenario has produced evidence. Keep the whole directory and the successful test result together. Discard incomplete runs. Files from different processes cannot fill gaps in a run.

The manifest records the OS, architecture, run ID and two SHA-256 fingerprints of sorted relative file paths and file content hashes. The source revision covers Cargo.toml, build.rs, src, the release and VCR suites and their shared test helpers. The inputs cover Cargo.lock, rust-toolchain.toml, fixtures, sources, spec, planning/coverage.tsv and release/claims.tsv. This works in an uncommitted workspace. Changes anywhere in those trees, including unregistered files under tests/release, require new evidence. The report checks both fingerprints against the checkout in which it runs.

Each manifest entry lists one hash per step in order, binding the run metadata, scenario, zero-based position and normalized step. The audit checks the length and every hash, including repeated calls and errors. The usage trace must include both ingests. A trace contains the operation, virtual time, claim and SHA-256 of each normalized result. IDs and business dates remain inside the digest. The harness verifies random signing secrets through both deliveries and excludes secrets, signatures, ports and HTTP dates from comparisons. Diagnostics use one-based step numbers and exclude payloads. Compare through the report command above because run IDs and manifest hashes differ between processes.

[claims.tsv](claims.tsv) lists the successful calls, signed deliveries and storage observations each scenario must demonstrate. T1, T2 and T6 rows apply to every named branch in that family. The third column of an S3 row holds a single identifier including spaces. Keep each [module's TSV](../tests/release) in sync with its registered rows. The audit checks the two sets, rejects missing or extra claims and counts required replays independently of the manifest. It joins the pinned OpenAPI operations and webhook keys and the archived MCP guide to the three spec inventories and [the assignment table](../planning/coverage.tsv). Discovery, schema registration, denied calls and assignment alone earn no behavioral credit.

Read the scope diagnostics alongside the inventory. The signed webhook checks cover 127 schemas, including standard and expanded forms. The service generates 105 through business actions or adapters. The audit expands each [producer inventory](../src/alerts/producers.tsv) row into its schema variants and checks the scenario assignment against the producer status. Only `notifications_delivery_only` and `deliveries_private` may claim the 21 schemas without business producers and the private test event. All 22 appear as `delivery-only` on stderr. The S3 parity scenario compares HTTP, JSONL and CSV results to the packaging pins through usage, costs and issued lines. Run both [packaging layouts](../packaging/README.md) separately to verify the container paths.

Without a report directory the audit lists planned claims. With a report directory it requires the manifest and all registered traces before labeling claims synthetic. Supplying a baseline additionally requires independent directories and run IDs. Same-platform repeats check determinism. The full gate requires one macOS run and one Linux run plus evidence for every inventory row. Preserve each job’s original outputs and exit status in trusted storage. These local integrity checks cannot authenticate a deliberately forged run.

## Linux comparison

For a separate Linux job, run the suite with the same inputs and set `ORB_RELEASE_OUTPUT` to a fresh directory. Transfer that whole directory as `$linux`. Alternatively, use the [comparison script](compare-linux.sh) on macOS with a **nonexistent** destination. If omitted, the script makes and prints a temporary directory that survives exit.

```sh
linux=$(mktemp -d)/linux
sh release/compare-linux.sh "$native" "$linux"
```

The script needs a responsive local engine on the Unix socket, the Rust image already cached at the Dockerfile digest, and the Linux dependency crates in the default crates.io sparse cache. It supplies the necessary index entries and crate archives without credentials, host mounts, the Docker socket or native traces. It disables image pulls and container networking. After the clean build and tests succeed, it extracts the Linux traces on the host before comparing. Both directories survive a mismatch. A failed container run produces no usable Linux evidence.

Run the comparison separately with `ORB_RELEASE_REQUIRE_CROSS=1` for platform and trace checks alone, or use the full inventory gate below.

```sh
ORB_RELEASE_REQUIRE_FULL=1 ORB_RELEASE_REPORT="$linux" ORB_RELEASE_BASELINE="$native" \
  cargo test --frozen -j 1 --test release audit::report_unverified_interfaces -- --exact --nocapture
```

## Final integration checks

Keep the same checkout and offline settings. Prepare the [pinned SDKs](../sdk/README.md) and both [local OCI images](../packaging/README.md) from the same service and packaging inputs. Use a local Docker engine. The commands below run the workspace, the two ignored SDK checks and the image phase through each network layout. None of these checks require hosted credentials.

```sh
cargo test --frozen -j 2 --no-fail-fast -- --test-threads=4
cargo test --frozen -j 1 --test sdk -- --ignored --test-threads=1
packaging/check.sh runner
packaging/check.sh dns
```

Keep both image IDs, the eight successful phases for each layout, the workspace and SDK test results, and all three trace directories with the inventory and scope diagnostics. The full inventory gate checks the saved scenarios. Independent review also requires these separate results on the submitted revision.

## Historical T5 difference

The pre-manifest macOS archive is historical diagnostic evidence. The audit rejects it as a current report or baseline. Its T5 steps 13, 23 and 24 cover cancellation preview, commit and replay. Step 26 covers the signed credit-note callback. [Correction pricing](../src/payments/notes.rs) now emits an empty `discounts` array on the credit note itself. The pinned [CreditNote schema](../sources/orb-openapi.json#/components/schemas/CreditNote) makes that field optional with an empty-array default. In a separate diagnostic, removing just this field from copies of the four normalized results reproduced all four archived hashes before and after restore. The refund remained USD 21.00. T5 explicitly requires the local empty-array convention across preview, commit, replay and delivery. The harness retains the field in every digest.

## What the tests establish

The [billing journey evidence](journeys.md) maps onboarding and T1–T6 to the ordered requests, rejected writes, financial readbacks, documented rules and outstanding hosted probes. Step numbers there refer to the current suite. The historical T5 positions above predate the added credit-note reads.

* The [synthetic cassette](../tests/vcr/usage.json) is replayed first through a strict four-step Rust client. The same client then sends its own requests directly to a clean twin and repeats after restore. It checks request replay, lookup of the original report, ordered query bytes, account alias, headers, body identity and pinned JSON schemas. Negative controls cover drift, unused and missing interactions, unrecognized fields, changed timing, unsupported origins and missing coverage.
* T1 races two scopes with shared aliases and keys. Each branch submits two reports totaling 150,000 units, replays a keyed upload, rejects a changed batch, repeats a row without an HTTP key and repartitions the usage. The published tiers and a local flat 8% tax fixture yield USD 107.00 plus 8.56. A single customer balance debit settles 115.56. An expanded invoice callback fails, the process restarts and the same bytes arrive signed for the retry instant. A keyed issue replay preserves one settlement.
* T2 compares Pacific and UTC billing months and stepped advances. T3 branches an advance fee through staging, cancellation, expiry and application. T4 exercises discounts, minimums and prepaid balance, including the fixed-only exception. T5 aborts a real SQLite correction commit and rejects the first credit-note callback. T6 reconciles replaced and reverted usage with open and issued credit-backed periods.
* Onboarding publishes filters after ingest and checks mixed charges, independent pools and manual issuance. A synced card settles automatically. After restore, a missing method fails collection, a synthetic portal session is created and a single-use token pays through the public invoice endpoint. No hosted checkout, mail or money moves. The MCP test checks discovery and round-trips a customer through tools and REST.
* The account, catalog, terms and billing suites exercise public operations and check readbacks. The two tool suites exercise scoped MCP calls with REST checks. The reporting scenario imports a one-off invoice line twice through the private journal, verifies USD 12.00 in revenue and USD 13.20 in receivables including tax, then checks that payment clears the receivable without changing revenue. The journal and aging controls receive no public API credit.

## Capture boundary

The harness accepts the synthetic format only. Any future recording requires separate explicit authorization for a verified disposable test account outside CI. Follow [the recording protocol](../spec/testing.md). Verify callback signatures before sanitization. Strip credentials, cookies, signatures, personal data and hosted links before writing, consistently remap opaque identifiers, retain exact decimals and calendar boundaries, then scan and independently review the sanitized material. The callback test exercises re-signing synthetic bytes and rejects changes to time or body. It does not import unsanitized recordings.
