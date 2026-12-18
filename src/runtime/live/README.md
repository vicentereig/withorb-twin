# Local billing activity

Run the twin from the repository root and open `/monitor/` on the loopback origin printed at startup. The executable embeds an allowlist of [monitor assets](monitor/) and its synthetic replay at compile time. Files in a run's working directory cannot override them. Private-control runs need initialization first. Each process selects exactly one run, account and mode. This read-only interface is local to the twin and is independent of Orb's public routes and webhook delivery.

## Connection and recovery

Upgrade `GET /monitor/live` over HTTP/1.1. Use a literal loopback address or localhost. Browser Origin must match Host. The route rejects query parameters. Within five seconds send a single JSON text frame containing `type` set to `subscribe` and `key` set to a synthetic admin key. An optional `scope` object requires an exact match for `run`, `account` and `mode`. An optional `cursor` contains the last applied `generation` string and integer `sequence`. Sending that cursor acknowledges receipt through the given sequence. The server rejects further application messages. Revoking the key ends access.

Data frames include `type`, `scope`, `generation`, `sequence` and the RFC3339 virtual `time`. The time is the as-of instant for the committed view.

| Frame | Consumer action |
| --- | --- |
| `snapshot` | Replace state with `entities`, indexed by type and ID. Show up to 256 recent `activity` frames as history. Their effects are already present. |
| `event` | Apply each next sequence once. Replace `entity` or remove it when `deleted` is true. Keep requests in the feed only. A sequence gap needs recovery from the last applied cursor. |
| `resumed` | Replay through this sequence has finished. Continue on the same connection. |
| `resnapshot_required` | Discard the cursor and reconnect fresh. Reason `expired` means the cursor is outside retention. Reason `generation` means the run restarted, reset, restored or exceeded the projection backlog. |
| `error` | Only `type` and `reason` are returned. Reasons are `invalid`, `uninitialized`, `unauthorized`, `scope` and `unavailable`. |

Events carry `kind`, `entity`, nullable `previous`, nullable signed decimal `delta`, `correlation_type`, `correlation_id` and `causation_id`. Amounts and quantities are strings. Match both correlation fields within one generation. Types are `event_id`, `invoice_id`, `subscription_id`, `request_key_id` (a generation-local digest), `request_id` and `job_id`. A shared correlation identifies related records. Only the causation reference identifies a specific triggering operation. The identifiers and configured names are visible to admins. Keep fixtures synthetic. Headers, provider routes, private control payloads, free-form properties, contact details and raw replay keys stay out of the stream.

## What changes a reading

* Request outcomes distinguish acceptance, replay, rejection, dry run and duplicate ingestion. Authenticated non-GET operations can produce request frames. File outcomes describe chunks and rejected rows. A request is never an instruction to increment a balance. As specified in [HTTP policy](../../../spec/http.md), ingest and event edits ignore the unsupported dry-run header.
* Executed ingest batches report `accepted` and `duplicates`. HTTP replay bypasses row processing and omits those counts. A successful single-ID `POST /events/search` reports `event_id`, explicit `timeframe_start` and `timeframe_end` when supplied, and the number of `matches`. For one returned original it includes `deprecated` and numeric units as an exact decimal string when present. Multiple input IDs have no individual readback. The [search contract](../../../spec/events.md) excludes amended events. Use the subscription usage read to corroborate corrections.
* Usage entities follow effective reports, including corrections and deprecation. Meter `reported.units` sums numeric `properties.units` for the customer across all time. Configured meters instead follow the current subscription window and the cumulative REST aggregation. `confirmed=false` and a null quantity indicate a failed calculation. Rollover keeps the prior window and quantity in `previous`.
* Credits show available balances by customer and currency with eligible block IDs and the latest ledger reference. A transaction can span several blocks. The delta is the net change in spendable balance. Inspect the ledger for the full split and any pending posting. Invoices show total, amount due and status. Payment attempts have their own IDs and pending, declined or succeeded status.
* Scheduled subscription changes expose the proposed plan and effective date alongside the current plan. The effective terms determine when the plan actually changes. Scheduler jobs retain their due instants even when a single clock advance crosses several transitions.

## Bounds and verification

The writer publishes only after SQLite commit. A dedicated thread projects the already encoded row. Each process retains up to 1,024 frames or 2 MiB, whichever is reached first. A bounded queue holds up to 32 pending commits with a 16 MiB backlog budget plus the latest authoritative row. Scheduler staging has a separate 32-step and 16 MiB limit. Exceeding either backlog starts a fresh generation from committed state. Clients share an immutable view and ring. There are at most 16 simultaneous connections, with 4 KiB input messages, 8 MiB snapshot frames and five-second send deadlines. Larger snapshots return `unavailable`. History is process-local and absent from checkpoints.

[The loopback integration suite](../../../tests/live_billing.rs) drives the normal executable, the local S3 fixture and the synthetic [usage cassette](../../../tests/vcr/usage.json). Run it offline with `CARGO_PROFILE_TEST_DEBUG=0 CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 cargo test --frozen -j 2 --test live_billing -- --nocapture --test-threads=2`.
