# Offline customer SDK checks

The [Rust harness](../tests/sdk.rs) starts a separate compiled twin for each client. It creates 21 synthetic customers at a frozen timestamp, reads both pages through raw HTTP and injects one 429. Each SDK uses its own retry and page iterator. The harness checks the exact request targets, status sequence, ordered IDs, cursors, page sizes and final outbox count. The client transports reject redirects and destinations outside the assigned loopback customer endpoint.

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
