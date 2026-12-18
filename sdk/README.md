# Offline customer SDK checks

The [Rust harness](../tests/sdk.rs) starts a separate compiled twin for each client. The [shared checks](../tests/mcp/sdk.rs) create 21 synthetic customers at a frozen timestamp and compare both pages over REST and MCP. Each SDK gets one injected 429 and uses its own retry and page iterator. The harness compares the full JSON responses before SDK decoding, request targets, status sequence, typed IDs and cursors. It verifies exactly one creation event per customer and repeats both REST reads after the clients finish. The client transports reject redirects and destinations outside the assigned loopback customer endpoint.

The tests use synthetic inputs. The workspace has no sanitized customer pagination recording. The [MCP checks](../tests/mcp.rs) run separately with Cargo and require neither SDK.

## Setup

Prepare the dependencies once from a package cache or with public registry access. From the repository root, using Python 3.11 and Node.js 26 with native TypeScript support, run

```sh
uv venv --python 3.11 sdk/.venv
uv pip install --python sdk/.venv/bin/python --only-binary :all: -r sdk/requirements.txt
npm ci --prefix sdk --ignore-scripts --no-audit --no-fund
```

## Verification

Run the clients offline with the preloaded Cargo dependencies.

```sh
cargo test --frozen --test sdk -- --ignored --test-threads=1
```

Set `SDK_PYTHON` to select a different interpreter with the pinned Python package. To run just one client, add `python_customers` or `typescript_customers` after `--ignored`. The clients receive a cleared environment with only the executable search path. They use the bootstrap fixture key and never require account credentials.

## Shared account and CLI

With `github.com/vicentereig/orb/cmd/orb@v0.2.0` on PATH, run the [combined customer check](../tests/mcp.rs) and [event search check](../tests/orb_cli.rs).

```sh
cargo test --frozen -j 2 --test mcp -- --ignored shared_customer_pages
cargo test --frozen -j 2 --test orb_cli -- --ignored search_replayed_usage
```

`shared_customer_pages` runs both SDKs on one account and checks that the CLI reads the same ordered IDs using the REST cursor. `search_replayed_usage` needs only the CLI. It compares ping and event search against the [synthetic usage cassette](../tests/vcr/usage.json). For the unresolved alias, REST and MCP return an explicit JSON null in `customer_id`. The released CLI emits an empty string because its Go SDK represents that nullable field as a string. The test checks each representation separately and compares every other event field exactly.
