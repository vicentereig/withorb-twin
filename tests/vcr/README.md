# Offline behavioral replay

[The integration tests](../strict_vcr.rs) run with the shared Cargo cache. The release suite also runs the original [usage cassette](usage.json) through the same driver.

```sh
export CARGO_PROFILE_TEST_DEBUG=0 CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0
cargo test --frozen -j 2 --test strict_vcr
cargo test --frozen -j 2 --test release replay -- --exact
cargo test --frozen -j 2 --test release vcr::
cargo test --frozen -j 2 --test runtime
```

## Adding a domain suite

Own a separate `tests/<area>_vcr.rs` integration target and a fixture under `tests/vcr/<area>/` or the area’s existing `tests/parity/<ticket>/` directory. Import `common`, `control` and [strict](strict.rs) as in [strict_vcr.rs](../strict_vcr.rs). No registration is needed. Keep the client's ordered `&[(i64, Value)]` plan independent of the tape. Each pair supplies the offset in seconds from the UTC anchor and a public request.

* `strict::playback(scenario, &tape, &requests)` checks the entire plan without starting a process. It returns the symbolic replies. Area tests own schema and independent business assertions.
* `strict::replay(scenario, &tape, &requests)` runs playback first. It sends the client plan to a clean loopback twin, restores a clean checkpoint and runs it again. It checks full JSON replies and meaningful headers on both passes, checks deterministic restoration and returns the second set of observed terminal replies.
* `strict::compare(scenario, step, at, &expected, &actual)` compares state, including projected reads, error responses and delivery evidence. Supply reviewed projections for scenarios needing custom setup. Use trusted scenario names, field names and virtual time. Differences serialize to `scenario`, one-based `step` (zero for setup), `field` and UTC `at`. Diagnostics omit values. An unexpected extra key is reported at its parent. Array positions are zero-based.

## Cassette contract

Use the exact metadata in [usage.json](usage.json). All current tapes are **synthetic** and require the default fingerprint, empty initial state, test account alias `synthetic`, March 1 UTC anchor, loopback Rust client and zero implicit retries. The twin controls clock, restart and delivery outcomes privately. Never put control commands, credentials, destination origins or signatures in a request.

Each interaction requires a nondecreasing `offset_seconds`, a `request` and a `reply`. Use an uppercase method, account alias, literal target without `/v1`, lowercase behavioral headers and optional JSON body. Preserve repeated query pairs in wire order. An absent request body differs from JSON null. Replies require status, headers and body (null for an empty response). The header lists in [strict.rs](strict.rs) define what is checked. Include the full error body and subsequent reads for a rejected mutation.

* Optional `bind` maps reply JSON pointers ending in `/id` to unique `{{name}}` tokens in those positions. Reuse the token in later targets, request values and expected replies. Bindings live for one pass. Distinct tokens must identify distinct opaque IDs. [Cash](harness/cash.json) binds a customer and transaction.
* For a GET, optional `poll` lists ordered full `intermediate` replies and strictly increasing absolute `retry_offsets` (up to 100 retries). Intermediates can repeat or be skipped. The normal `reply` is mandatory and terminal. Reserve the entire polling window before the next step. [Backfill](harness/backfill.json) polls until reflection. The deadline and allowed states are explicit.

## Evidence and limits

* **Documented** — [HTTP idempotency](../../spec/http.md#mutations-and-headers) covers retry markers and conflicts. The [event contract](../../spec/events.md) and [pinned API](../../sources/orb-openapi.json) cover ingestion, dated search and scheduled backfill reflection. [Customer cash balance](../../spec/balances.md#customer-cash-balance) covers the adjustment and history. Exact representations and timings in these tapes are local evidence.
* **Twin-only** — The seed verifies one seven-unit row after two uploads. Cash records a synthetic local USD 12.00 adjustment, successful retry, conflicting USD 13.00 request, 409 body, unchanged balance and one history row. The backfill fixture is hand-authored with a two-second close. The isolation test uses the same SQLite database and request keys in two accounts, distinct amounts, a simulated rejected delivery, process death, restart and restore. It checks each account's reads and callback payload digests. The changed balance and truncated polling budget are intentional negative controls in memory.
* **Unresolved** — No hosted observation was made. Exact conflict text and headers, asynchronous timing, and provider or callback behavior require a separately authorized disposable test account and reviewed sanitized observations under [the recording protocol](../../spec/testing.md#proposed-vcr-protocol-for-local-runs-and-github-actions). Preserve the source manifest separately. Never relabel a capture as synthetic.
