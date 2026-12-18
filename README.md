# Orb Twin

Orb Twin is a local simulator for testing Orb billing integrations. Send usage events, apply subscription prices and prepaid credits, then inspect the invoice and signed webhooks. The [Rust service](DEVELOPMENT.md) uses bundled SQLite, synthetic credentials and a clock you can control. You can run it without an Orb account.

**What happens when chat and a coding agent share 100 credits for a week?** In the [local browser test](tests/monitor/shared-allowance.test.mjs), Juniper Studio sends 30 messages at 1 credit each and runs its coding agent 18 times at 5 credits each. A retry adds nothing. The two meters total 120 credits, so the twin invoices **20 × $0.05 = $1.00**. The customer and billing terms are fictional.

[![Orb Twin shows 30 messages, 18 agent runs, a duplicate batch and a $1.00 overage](showcase/poster.png)](showcase/github.mp4)

[Watch the shared allowance](showcase/github.mp4) (52 seconds, silent) · [Captions](showcase/github.vtt) · [Reproduce the recording](showcase/README.md) · [Check the bill](ARCHITECTURE.md#bill-in-credits-and-invoice-the-overage-in-usd)

## Quickstart

Use the [orb CLI](https://github.com/vicentereig/orb) or curl to ping the twin and search for events. The CLI integration test runs without curl. To upload an event to your own running twin, use curl. The CLI has no ingestion command in v0.2.0.

Use a POSIX shell on macOS or Linux with [Rust 1.95.0](rust-toolchain.toml), Cargo and a C compiler. On macOS, use a regular terminal so the service can install its [offline sandbox](DEVELOPMENT.md#isolation-and-limits).

From the repository root, cache dependencies once with registry access. The launcher builds and runs offline after that.

```sh
cargo fetch --locked
./orb-twin --port 18765
```

Wait for the first JSON line to show `"ready":true` and `"baseUrl":"http://127.0.0.1:18765/v1"`. Leave the service running. In a second terminal, set the API address for either client.

```sh
base=http://127.0.0.1:18765/v1
```

### Use the orb CLI

Install [vicentereig/orb](https://github.com/vicentereig/orb) with Go 1.25 or later. Add the install directory to this terminal’s `PATH`.

```sh
go install github.com/vicentereig/orb/cmd/orb@v0.2.0
gobin=$(go env GOBIN)
gopath=$(go env GOPATH)
export PATH="${gobin:-${gopath%%:*}/bin}:$PATH"
```

Use a shell function to keep the local URL and synthetic key together. It leaves your usual Orb credentials untouched.

```sh
twin_orb() {
  ORB_BASE_URL="${base:?set base first}" ORB_API_KEY=twin-synthetic-test orb "$@"
}
twin_orb ping
```

Expect `"success":true` and `"response":"pong"`. To test a retry without curl, run the [CLI integration test](tests/orb_cli.rs) from the repository root.

```sh
cargo test --frozen --test orb_cli -- --ignored
```

The test starts a separate twin, sends the same upload twice over HTTP and uses the CLI to verify that one seven-unit event remains. It leaves your running twin unchanged. To search for the event yourself, upload it below.

### Upload an event with curl

[Check connectivity](tests/bootstrap.rs#L13) with the default synthetic key.

```sh
auth='Authorization: Bearer twin-synthetic-test'
curl -isS -H "$auth" "$base/ping"
```

Expect HTTP 200 and `{"response":"pong"}`. Now send seven units of usage from the [synthetic usage fixture](tests/vcr/usage.json). Keep the timestamp as written. It falls one second before the [fixture clock](fixtures/bootstrap.json).

```sh
curl -isS -H "$auth" -H 'Content-Type: application/json' \
  -H 'Idempotency-Key: upload' \
  -d '{"events":[{"event_name":"calls","external_customer_id":"sample",
       "timestamp":"2026-02-28T23:59:59Z","properties":{"units":7},
       "idempotency_key":"row"}]}' "$base/ingest"
```

Run the same upload again. Both calls return HTTP 200 and `{"validation_failed":[]}`. The header `idempotent-replayed: true` on the second response confirms replay of request key `upload`.

### Find the event with either client

Search for event key `row` in the fixture’s time window. The CLI defaults to the previous week, which can miss the fixture.

```sh
twin_orb events search --id row \
  --from 2026-02-28T23:59:00Z --to 2026-03-01T00:00:00Z
```

The CLI returns the events in `data.data`. With curl, use the same event key and time window.

```sh
curl -sS -H "$auth" -H 'Content-Type: application/json' \
  -d '{"event_ids":["row"],"timeframe_start":"2026-02-28T23:59:00Z",
       "timeframe_end":"2026-03-01T00:00:00Z"}' "$base/events/search"
```

The HTTP response lists events in `data`. Both clients should show one entry with `id` equal to `row` and `properties.units` equal to `7`. Press **Ctrl-C** in the first terminal to stop the service and discard its in-memory state.

## Run a billing scenario

Each integration test starts its own twin and sets up its own data. Run a command from the repository root, or run `cargo test --frozen` for the default offline suite.

### [Duplicate usage and invoice retries](tests/release/scenarios.rs#L326)

The twin counts 150,000 units once across retries. The tiered charge of $107.00 plus $8.56 in tax settles with one $115.56 debit. After a restart, the twin retries the signed webhook and replays the issue response with the same request key.

```sh
cargo test --frozen --test release scenarios::parallel_restore_and_restart -- --exact
```

### [Credit alerts and top-ups](tests/alerts.rs#L165)

A drop from 11 to 10 credits triggers a 25-credit top-up that awaits payment. The alert fires one credit later, when the balance falls below 10.

```sh
cargo test --frozen --test alerts strict_balance_and_real_gated_topup -- --exact
```

### [Usage corrections](tests/release/scenarios.rs#L650)

A backfill changes 7 units to 9. Reverting restores 7. The ledger follows both changes and the issued invoice stays intact.

```sh
cargo test --frozen --test release scenarios::t6_open_and_issued_backfill_history -- --exact
```

### [Request replay](tests/vcr/mod.rs#L141)

The client checks the same requests against a synthetic cassette, then runs them against the twin before and after a restore.

```sh
cargo test --frozen --test release replay -- --exact
```

### [File ingestion](tests/release/storage.rs#L369)

HTTP, JSONL and CSV produce matching usage, costs and issued invoice lines.

```sh
cargo test --frozen --test release storage::storage_parity -- --exact
```

### [MCP and REST](tests/release.rs#L67)

The test creates a customer through MCP and reads back the same customer through both interfaces.

```sh
cargo test --frozen --test release mcp_reads_back_a_customer_through_rest -- --exact
```

For a closer look at billing decisions, see [daily usage windows](tests/metrics.rs#L259), [half-cent discount rounding](tests/invoices.rs#L198), [license allocations and shared credits](tests/payments/integration.rs#L298) and [scheduled plan versions](tests/subscriptions.rs#L221). In the [declined payment test](tests/payments.rs#L115), the request returns HTTP 200 while the invoice remains `issued` and `payment_attempts[0].succeeded` is `false`. The [refund test](tests/payments.rs#L173) checks that a refund credit note adds USD 20.00 to the customer's balance while preserving the original payment and invoice status.

## Connect a client

| Interface | How to use it |
|---|---|
| [REST](DEVELOPMENT.md#http-contracts-and-local-policies) | Point your client at the reported `baseUrl`, including `/v1` once. Use a synthetic bearer key. The [Python and TypeScript SDK tests](sdk/README.md) cover pagination and retries. |
| [Model Context Protocol](DEVELOPMENT.md#mcp-and-sdk-compatibility) | Replace `/v1` with `/mcp` on the same listener. Send stateless Streamable HTTP requests with the same key. Tool calls share REST permissions and state. Use REST to ingest or amend events. |
| [Webhooks](DEVELOPMENT.md#webhook-delivery) | Attach a [local receiver](tests/webhooks/receiver.rs) through the control socket to check signatures and retries. The twin never connects to the registered URL. |
| [Local S3 and SQS](DEVELOPMENT.md#local-s3-ingestion) | Configure the storage fixture through the control socket. Upload JSONL or CSV to the returned loopback endpoint and drive the queue with the virtual clock. |

### Control time and failures

The default run starts in memory. For [private controls](DEVELOPMENT.md#private-runtime-controls), launch with `--control DIR` using a fresh directory name. Send `initialize` with revision `synthetic-1` and a run, account and mode over the reported Unix socket. HTTP returns 401 until initialization. The [test client](tests/common/control.rs) shows the request format.

Use `advance` to run jobs through a UTC instant or `drain` to run jobs due now. Save a `checkpoint`, use `arrange` to simulate a timeout or rejection, then `inspect` the trace. Use `restore` to try another outcome from the same state. Add `--database PATH` for a dedicated SQLite file that survives restarts.

## Follow a bill

The twin keeps raw usage and the terms in effect for each period. It calculates the charges and reconciles them against what it already issued. A usage alert can fire before late reports arrive. Those reports can change an upcoming invoice while a settled invoice retains its original charges.

Start with [how an event becomes a bill](spec/architecture.md). The implementation guides describe the supported subsets of [metrics](src/metrics/README.md), [rating](src/rating/README.md), [subscriptions](src/subscriptions/README.md), [licenses](src/licenses/README.md), [credit balances](src/ledger/README.md), [alerts](src/alerts/README.md) and [invoice reconciliation](src/invoices/README.md).

## Coverage and limits

The [offline release checks](release/README.md) used synthetic data for 198 HTTP operations, 114 MCP tools, 127 webhook schemas and three S3 checks. **Live Orb compatibility remains unverified.** Payment and provider fixtures move no money.

Billing actions and provider adapters trigger events covering 105 webhook schemas. For the other 22, the tests establish signed delivery only. You can test how a receiver handles these payloads. Check the [producer inventory](src/alerts/producers.tsv) before relying on a billing change to trigger a particular event.

The macOS and Docker Linux runs matched across 61 traces on ARM64. Both [container layouts](packaging/README.md) passed locally, with macOS as the host for the published-port check. Hosted Ubuntu amd64 runners and native Linux host port forwarding remain unverified. The [runtime specification](spec/runtime.md) describes the release gates.

## API reference

The [13 December 2026 snapshot](spec/snapshot.md) covers [Orb's public documentation](https://docs.withorb.com/overview) and its [OpenAPI 3.1 definition](sources/orb-openapi.json). The indexes describe the published contracts. The twin uses local rules where the documentation leaves a question open.

| Index | What to look for |
|---|---|
| [HTTP operations](spec/paths.tsv) | Look up one of 198 operations across 150 paths, relative to `/v1`. Follow the JSON pointer for parameters, bodies and responses. |
| [Webhook schemas](spec/webhooks.tsv) | Dispatch on the payload's event type. Of 91 types, 36 have an alternate `.standard` schema. |
| [MCP tools](spec/mcp.tsv) | Look up a tool by name and find its inferred HTTP mapping. The twin derives local argument shapes from OpenAPI. |
| [Component schemas](spec/schemas.tsv) | Jump to one of 837 declarations by line number. Reference counts track reachability from HTTP operations and webhooks. Check the declaration and documentation for deprecation. |
| [Page manifest](sources/pages.tsv) | Find the original URL and line range for any of 451 pages in the [documentation export](sources/llms-full.txt). |

For the rules behind a request, see [HTTP and retries](spec/http.md), [MCP and read models](spec/projections.md), [events](spec/events.md), [attribution](spec/attribution.md), [pricing](spec/pricing.md), [subscription changes](spec/subscriptions.md), [invoices](spec/invoices.md), [balances](spec/balances.md), [notifications](spec/notifications.md) and [integrations](spec/integrations.md).

The [source audit](spec/snapshot.md) reconciles the [index](sources/llms.txt), [sitemap](sources/sitemap.xml) and export. The archive covers public documentation text and the API definition. See [supplemental pages and broken links](spec/supplement.md) for gaps. Replay fixtures against their [pinned sources](sources/SHA256SUMS). Any future recording requires explicit authorization, a verified disposable test account and synthetic data. Follow the [VCR protocol](spec/testing.md#proposed-vcr-protocol-for-local-runs-and-github-actions) to sanitize recordings before saving them.
